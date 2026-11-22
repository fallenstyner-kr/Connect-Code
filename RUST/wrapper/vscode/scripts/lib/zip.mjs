/**
 * Minimal build-time zip reader.
 *
 * Lifted out of `vendor-python-runtime.mjs` (2026-09-02) when `verify-plan.mjs`
 * needed the same thing to look inside the generated `.pptx`. Two hand-written
 * zip parsers in `scripts/` would have been the *exact* defect this repository
 * keeps rediscovering — a correct implementation that only one caller uses, and
 * a copy beside it that drifts. There is one now.
 *
 * Deliberately **not** the runtime `ooxmlRead` parser: that one is tuned for
 * OOXML documents (its `maxPartBytes` budget is sized for document parts and
 * would reject a 20 MB compiled extension) and it is a parser for *untrusted*
 * input. Everything read here is produced by this repository's own build, or is
 * an archive whose sha256 already matched its pin — the integrity boundary is
 * the digest, not the parser.
 *
 * Refuses zip64 outright instead of mis-parsing it. Nothing read here uses it;
 * if something ever does, a loud failure is the right answer.
 */
import { inflateRawSync } from "node:zlib";

/** Read a zip's central directory. */
export function readZipEntries(buf) {
  const EOCD = 0x06054b50;
  let eocd = -1;
  for (let i = buf.length - 22; i >= 0 && i > buf.length - 22 - 65_536; i -= 1) {
    if (buf.readUInt32LE(i) === EOCD) { eocd = i; break; }
  }
  if (eocd < 0) throw new Error("not a zip archive (no end-of-central-directory record)");

  const count = buf.readUInt16LE(eocd + 10);
  const size = buf.readUInt32LE(eocd + 12);
  const offset = buf.readUInt32LE(eocd + 16);
  if (offset === 0xffffffff || size === 0xffffffff || count === 0xffff) {
    throw new Error("zip64 archives are not supported by this script");
  }

  const entries = [];
  let p = offset;
  for (let i = 0; i < count; i += 1) {
    if (buf.readUInt32LE(p) !== 0x02014b50) throw new Error("corrupt central directory");
    const method = buf.readUInt16LE(p + 10);
    const crc = buf.readUInt32LE(p + 16);
    const compressedSize = buf.readUInt32LE(p + 20);
    const uncompressedSize = buf.readUInt32LE(p + 24);
    const nameLen = buf.readUInt16LE(p + 28);
    const extraLen = buf.readUInt16LE(p + 30);
    const commentLen = buf.readUInt16LE(p + 32);
    const localOffset = buf.readUInt32LE(p + 42);
    const name = buf.toString("utf8", p + 46, p + 46 + nameLen);
    entries.push({ name, method, crc, compressedSize, uncompressedSize, localOffset });
    p += 46 + nameLen + extraLen + commentLen;
  }
  return entries;
}

/** Inflate one entry returned by {@link readZipEntries}. */
export function readZipEntry(buf, entry) {
  if (buf.readUInt32LE(entry.localOffset) !== 0x04034b50) throw new Error(`corrupt local header: ${entry.name}`);
  const nameLen = buf.readUInt16LE(entry.localOffset + 26);
  const extraLen = buf.readUInt16LE(entry.localOffset + 28);
  const start = entry.localOffset + 30 + nameLen + extraLen;
  const payload = buf.subarray(start, start + entry.compressedSize);
  if (entry.method === 0) return payload;
  if (entry.method !== 8) throw new Error(`unsupported compression method ${entry.method}: ${entry.name}`);
  return inflateRawSync(payload);
}
