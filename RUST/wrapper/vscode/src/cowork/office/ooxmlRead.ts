/**
 * A bounded ZIP reader for OOXML packages (GUI_Plan 43 §5.2, G-04).
 *
 * `ooxmlValidator.ts` already had a reader, and the plan's first instinct was to
 * promote it as-is. It could not be promoted as-is: it trusts the central
 * directory's entry count, never looks at uncompressed size, never checks CRC or
 * compression ratio, and treats every non-store method as deflate. That was
 * *fine* for its original job — checking bytes this repository had just produced
 * — and is not fine for its new one. `excel_read` and `excel_edit_cells` open
 * files the user points at, so the input is now attacker-influenced, and a reader
 * without bounds is where a 40 KB file becomes 4 GB of resident memory.
 *
 * Bounds, and where the numbers come from:
 *
 * | limit | value | why |
 * | --- | --- | --- |
 * | entries | 4,096 | a real workbook has tens of parts; thousands means generated |
 * | one part | 64 MiB | matches `validateOfficePackage`'s package ceiling |
 * | all parts | 128 MiB | the aggregate a single call may materialize |
 * | ratio | 100:1 | ordinary XML compresses ~10:1; 1000:1 is a bomb |
 *
 * The time cost of those limits was measured rather than assumed: inflating a
 * maximally-compressible 128 MiB payload takes ~70 ms on the development machine,
 * and `maxOutputLength` rejects an over-cap stream in ~4 ms *without allocating
 * the output*. That is why this is a plain synchronous reader and not the
 * cancellable worker §5.2 held open as a possibility — a worker would add a
 * process boundary and a cancellation protocol to avoid a 70 ms pause.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { inflateRawSync } from "node:zlib";
import { crc32 } from "./ooxmlZip.js";

export interface OoxmlZipEntry {
  /** Canonical part name, forward-slashed. */
  name: string;
  bytes: Uint8Array;
}

export interface OoxmlReadLimits {
  maxEntries: number;
  maxPartBytes: number;
  maxTotalBytes: number;
  maxRatio: number;
}

export const DEFAULT_OOXML_READ_LIMITS: OoxmlReadLimits = {
  maxEntries: 4096,
  maxPartBytes: 64 * 1024 * 1024,
  maxTotalBytes: 128 * 1024 * 1024,
  maxRatio: 100,
};

/**
 * Every rejection carries a stable code and no content.
 *
 * The message reaches logs and, through the tool result, the model — so it names
 * the structural fault and never a cell value, a sheet name, or a path.
 */
export class OoxmlReadError extends Error {
  constructor(readonly code: string, detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "OoxmlReadError";
  }
}

const LOCAL_HEADER_SIGNATURE = 0x04034b50;
const CENTRAL_HEADER_SIGNATURE = 0x02014b50;
const END_OF_CENTRAL_SIGNATURE = 0x06054b50;
const ZIP64_LOCATOR_SIGNATURE = 0x07064b50;
const METHOD_STORE = 0;
const METHOD_DEFLATE = 8;
/** General-purpose bit 0: the entry is encrypted. */
const FLAG_ENCRYPTED = 0x0001;
/** General-purpose bit 3: sizes live in a trailing data descriptor, not the header. */
const FLAG_DATA_DESCRIPTOR = 0x0008;

const utf8Decoder = new TextDecoder();

interface CentralEntry {
  name: string;
  method: number;
  flags: number;
  crc: number;
  compressedSize: number;
  uncompressedSize: number;
  localHeaderOffset: number;
}

/**
 * Canonicalize a part name and refuse the shapes that let one entry impersonate
 * another.
 *
 * This matters even though nothing here is written to disk. The package checks
 * downstream ask "is there an `xl/externalLinks/` part?" by name; an archive
 * carrying `xl/./externalLinks/x.xml` or `xl\externalLinks\x.xml` answers no to a
 * naive comparison and yes to the application that opens it. Normalizing first
 * and rejecting duplicates afterwards is what makes a name-based check mean
 * something.
 */
function canonicalPartName(raw: string): string {
  if (raw.includes("\0")) throw new OoxmlReadError("OOXML_ZIP_BAD_NAME", "entry name contains NUL");
  const slashed = raw.replace(/\\/g, "/");
  if (slashed.startsWith("/") || /^[A-Za-z]:/.test(slashed)) throw new OoxmlReadError("OOXML_ZIP_BAD_NAME", "absolute entry name");
  const parts: string[] = [];
  for (const segment of slashed.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") throw new OoxmlReadError("OOXML_ZIP_BAD_NAME", "entry name escapes the package");
    parts.push(segment);
  }
  if (parts.length === 0) throw new OoxmlReadError("OOXML_ZIP_BAD_NAME", "empty entry name");
  return parts.join("/");
}

function findEndOfCentralDirectory(bytes: Uint8Array, view: DataView): number {
  // The comment field is empty in everything this repo produces, so the record is
  // at the very end — but a file we did not write may carry one, so scan.
  const maxScan = Math.min(bytes.length, 66 * 1024);
  for (let offset = bytes.length - 22; offset >= bytes.length - maxScan && offset >= 0; offset -= 1) {
    if (view.getUint32(offset, true) === END_OF_CENTRAL_SIGNATURE) return offset;
  }
  throw new OoxmlReadError("OOXML_ZIP_NO_EOCD", "end-of-central-directory record not found");
}

function readCentralDirectory(bytes: Uint8Array, limits: OoxmlReadLimits): CentralEntry[] {
  if (bytes.length < 22) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const end = findEndOfCentralDirectory(bytes, view);

  // ZIP64 changes where the sizes and offsets live. Rather than implement a second
  // parse path for a format no Office writer produces for documents this size,
  // refuse it by name so the failure is explicit instead of a misread offset.
  if (end >= 20 && view.getUint32(end - 20, true) === ZIP64_LOCATOR_SIGNATURE) {
    throw new OoxmlReadError("OOXML_ZIP_UNSUPPORTED", "ZIP64 archives are not supported");
  }
  if (view.getUint16(end + 4, true) !== 0 || view.getUint16(end + 6, true) !== 0) {
    throw new OoxmlReadError("OOXML_ZIP_UNSUPPORTED", "multi-disk archives are not supported");
  }

  const count = view.getUint16(end + 10, true);
  const totalCount = view.getUint16(end + 8, true);
  if (count !== totalCount) throw new OoxmlReadError("OOXML_ZIP_UNSUPPORTED", "split archive");
  if (count > limits.maxEntries) throw new OoxmlReadError("OOXML_ZIP_TOO_MANY_ENTRIES", `${count} entries`);

  let cursor = view.getUint32(end + 16, true);
  const directorySize = view.getUint32(end + 12, true);
  if (cursor + directorySize > bytes.length) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED", "central directory runs past end of file");
  const directoryEnd = cursor + directorySize;

  const entries: CentralEntry[] = [];
  const seen = new Set<string>();
  for (let index = 0; index < count; index += 1) {
    if (cursor + 46 > directoryEnd) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED", "central directory entry runs past its declared size");
    if (view.getUint32(cursor, true) !== CENTRAL_HEADER_SIGNATURE) throw new OoxmlReadError("OOXML_ZIP_BAD_HEADER", "central directory signature mismatch");
    const flags = view.getUint16(cursor + 8, true);
    const method = view.getUint16(cursor + 10, true);
    const crc = view.getUint32(cursor + 16, true);
    const compressedSize = view.getUint32(cursor + 20, true);
    const uncompressedSize = view.getUint32(cursor + 24, true);
    const nameLength = view.getUint16(cursor + 28, true);
    const extraLength = view.getUint16(cursor + 30, true);
    const commentLength = view.getUint16(cursor + 32, true);
    const localHeaderOffset = view.getUint32(cursor + 42, true);
    const nameStart = cursor + 46;
    if (nameStart + nameLength > directoryEnd) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED", "entry name runs past the central directory");

    const name = canonicalPartName(utf8Decoder.decode(bytes.subarray(nameStart, nameStart + nameLength)));
    // Directory markers carry no data and no meaning for a package reader.
    const isDirectoryMarker = uncompressedSize === 0 && compressedSize === 0 && /\/$/.test(utf8Decoder.decode(bytes.subarray(nameStart, nameStart + nameLength)));
    if (!isDirectoryMarker) {
      if (seen.has(name)) throw new OoxmlReadError("OOXML_ZIP_DUPLICATE_PART", "two entries canonicalize to the same part name");
      seen.add(name);
      entries.push({ name, method, flags, crc, compressedSize, uncompressedSize, localHeaderOffset });
    }
    cursor = nameStart + nameLength + extraLength + commentLength;
  }
  return entries;
}

/**
 * Read and verify one entry's bytes.
 *
 * The order is deliberate: everything cheap and declarative is checked *before*
 * a single byte is inflated, so a hostile archive is rejected from its own
 * headers rather than by running out of memory.
 */
function readEntryBytes(bytes: Uint8Array, view: DataView, entry: CentralEntry, limits: OoxmlReadLimits, remainingBudget: number): Uint8Array {
  if ((entry.flags & FLAG_ENCRYPTED) !== 0) throw new OoxmlReadError("OOXML_ZIP_ENCRYPTED", "encrypted entries are not supported");
  if ((entry.flags & FLAG_DATA_DESCRIPTOR) !== 0 && entry.uncompressedSize === 0 && entry.compressedSize === 0) {
    throw new OoxmlReadError("OOXML_ZIP_UNSUPPORTED", "entry sizes are only in a trailing data descriptor");
  }
  if (entry.method !== METHOD_STORE && entry.method !== METHOD_DEFLATE) {
    // The old reader treated every non-store method as deflate, which turns an
    // unsupported compressor into a corrupt-data error at best.
    throw new OoxmlReadError("OOXML_ZIP_UNSUPPORTED", `compression method ${entry.method}`);
  }
  if (entry.uncompressedSize > limits.maxPartBytes) throw new OoxmlReadError("OOXML_ZIP_PART_TOO_LARGE", `${entry.uncompressedSize} bytes`);
  if (entry.uncompressedSize > remainingBudget) throw new OoxmlReadError("OOXML_ZIP_TOTAL_TOO_LARGE", "package exceeds the aggregate uncompressed limit");
  if (entry.compressedSize > 0 && entry.uncompressedSize / entry.compressedSize > limits.maxRatio) {
    throw new OoxmlReadError("OOXML_ZIP_RATIO", `${Math.round(entry.uncompressedSize / entry.compressedSize)}:1`);
  }

  const header = entry.localHeaderOffset;
  if (header + 30 > bytes.length || view.getUint32(header, true) !== LOCAL_HEADER_SIGNATURE) {
    throw new OoxmlReadError("OOXML_ZIP_BAD_HEADER", "local header signature mismatch");
  }
  const localNameLength = view.getUint16(header + 26, true);
  const localExtraLength = view.getUint16(header + 28, true);
  const localNameStart = header + 30;
  if (localNameStart + localNameLength > bytes.length) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED", "local header name runs past end of file");
  // Local and central names must agree. When they do not, two readers disagree
  // about what the archive contains — which is the whole trick behind a package
  // that passes a name-based check and then opens as something else.
  const localName = canonicalPartName(utf8Decoder.decode(bytes.subarray(localNameStart, localNameStart + localNameLength)));
  if (localName !== entry.name) throw new OoxmlReadError("OOXML_ZIP_HEADER_MISMATCH", "local and central entry names differ");

  const start = localNameStart + localNameLength + localExtraLength;
  const finish = start + entry.compressedSize;
  if (finish > bytes.length) throw new OoxmlReadError("OOXML_ZIP_TRUNCATED", "entry data runs past end of file");
  const payload = bytes.subarray(start, finish);

  let inflated: Uint8Array;
  if (entry.method === METHOD_STORE) {
    inflated = payload;
  } else {
    try {
      // `maxOutputLength` is the load-bearing part: it makes the decompressor
      // refuse mid-stream rather than allocating first and checking after.
      inflated = inflateRawSync(payload, { maxOutputLength: Math.max(1, Math.min(limits.maxPartBytes, remainingBudget)) }) as unknown as Uint8Array;
    } catch (error) {
      const code = (error as { code?: string }).code;
      if (code === "ERR_BUFFER_TOO_LARGE" || code === "ERR_OUT_OF_RANGE") throw new OoxmlReadError("OOXML_ZIP_PART_TOO_LARGE", "decompressed output exceeded the limit");
      throw new OoxmlReadError("OOXML_ZIP_CORRUPT", "entry could not be decompressed");
    }
  }
  if (inflated.length !== entry.uncompressedSize) throw new OoxmlReadError("OOXML_ZIP_SIZE_MISMATCH", "decompressed size differs from the directory entry");
  // CRC last, because it is the only check that has to touch every byte. A
  // mismatch here means the archive is corrupt or was assembled by hand.
  if ((crc32(inflated) >>> 0) !== (entry.crc >>> 0)) throw new OoxmlReadError("OOXML_ZIP_CRC", "entry checksum mismatch");
  return inflated;
}

/**
 * Read every part of an OOXML package, bounded.
 *
 * Throws `OoxmlReadError` on the first structural fault: a package that fails any
 * of these checks is not a package this code will half-read.
 */
export function readZipEntries(bytes: Uint8Array, limits: OoxmlReadLimits = DEFAULT_OOXML_READ_LIMITS): OoxmlZipEntry[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const central = readCentralDirectory(bytes, limits);
  const result: OoxmlZipEntry[] = [];
  let budget = limits.maxTotalBytes;
  for (const entry of central) {
    const partBytes = readEntryBytes(bytes, view, entry, limits, budget);
    budget -= partBytes.length;
    result.push({ name: entry.name, bytes: partBytes });
  }
  return result;
}

/** The part names in the package, without decompressing anything. */
export function readZipEntryNames(bytes: Uint8Array, limits: OoxmlReadLimits = DEFAULT_OOXML_READ_LIMITS): string[] {
  return readCentralDirectory(bytes, limits).map((entry) => entry.name);
}

/**
 * Read one named part. Returns `undefined` when the package does not contain it —
 * a missing optional part (`xl/sharedStrings.xml`) is normal, unlike a malformed
 * one, which still throws.
 */
export function readZipPart(bytes: Uint8Array, name: string, limits: OoxmlReadLimits = DEFAULT_OOXML_READ_LIMITS): Uint8Array | undefined {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const wanted = canonicalPartName(name);
  const entry = readCentralDirectory(bytes, limits).find((item) => item.name === wanted);
  if (!entry) return undefined;
  return readEntryBytes(bytes, view, entry, limits, limits.maxTotalBytes);
}

/** UTF-8 text of one part, for the XML parts every OOXML reader here works with. */
export function readZipPartText(bytes: Uint8Array, name: string, limits: OoxmlReadLimits = DEFAULT_OOXML_READ_LIMITS): string | undefined {
  const part = readZipPart(bytes, name, limits);
  return part === undefined ? undefined : utf8Decoder.decode(part);
}
