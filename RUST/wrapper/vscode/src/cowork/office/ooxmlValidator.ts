/**
 * Output validator for generated OOXML packages (GUI_Plan 40 §7.3, §8.3).
 *
 * The plan wrote this check for bytes produced by a third-party sidecar, where
 * an external relationship or a query connection could arrive from code this
 * repository does not own. The in-process writers emit no such parts, so this
 * is no longer the security boundary it was — it is a self-check that the
 * package we are about to hand the user is actually the shape we intended.
 *
 * Kept because "the exporter cannot emit that" is a claim, and an assertion on
 * the finished bytes is the only thing that can falsify it after a future edit.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { OoxmlReadError, readZipEntries, type OoxmlZipEntry } from "./ooxmlRead.js";

/** Local file header signature; a valid ZIP starts with it. */
const ZIP_LOCAL_SIGNATURE = [0x50, 0x4b, 0x03, 0x04];

export type OfficePackageKind = "pptx" | "xlsx" | "docx";

export interface OoxmlValidationResult {
  ok: boolean;
  /** Stable codes, safe to log — no user content, no paths. */
  errors: string[];
}

/**
 * Parts whose presence means the document can reach outside the file.
 *
 * `externalLinks`/`connections` pull spreadsheet data from another workbook or
 * a database on open; `oleObject` embeds a launchable payload; `vbaProject`
 * makes it macro-enabled. None are produced here, and a file carrying one
 * should never reach the user's chosen destination.
 */
const FORBIDDEN_PART_MARKERS: readonly string[] = [
  "xl/externalLinks/",
  "xl/connections.xml",
  "xl/queryTables/",
  "vbaProject.bin",
  "oleObject",
];

/** Required parts per kind. A package missing one will not open. */
const REQUIRED_PARTS: Readonly<Record<OfficePackageKind, readonly string[]>> = {
  pptx: [
    "[Content_Types].xml",
    "_rels/.rels",
    "ppt/presentation.xml",
    "ppt/slideMasters/slideMaster1.xml",
    "ppt/theme/theme1.xml",
  ],
  xlsx: [
    "[Content_Types].xml",
    "_rels/.rels",
    "xl/workbook.xml",
  ],
  /**
   * DOCX is the one kind this repository does not write itself.
   *
   * The `docx` package builds the archive, so unlike pptx/xlsx there is no
   * "the exporter cannot emit that" claim to fall back on — the bytes come
   * from code outside this tree and change when that dependency is upgraded.
   * That makes the check here worth more for docx than for the two kinds it
   * was originally written for, not less (GUI_Plan 44 감사 G-1).
   */
  docx: [
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
  ],
};

/**
 * The package-shape checks below read parts through `ooxmlRead.ts`.
 *
 * This file used to carry its own central-directory parser and inflater. They
 * moved (GUI_Plan 43 §5.2) because `excel_*`/`ppt_*` read files the user points
 * at, and the same reader now has to survive input this repository did not
 * write — bounds, CRC, canonical names and all. One reader, so a package cannot
 * look different to the validator than it does to the tool that opens it.
 */
const utf8Decoder = new TextDecoder();

/**
 * Check a finished package before it is committed to the user's destination.
 *
 * `maxBytes` guards the destination, not memory — the bytes are already in
 * hand by the time this runs.
 */
export function validateOfficePackage(
  bytes: Uint8Array,
  kind: OfficePackageKind,
  maxBytes = 64 * 1024 * 1024,
): OoxmlValidationResult {
  const errors: string[] = [];

  if (bytes.length === 0) return { ok: false, errors: ["OOXML_EMPTY"] };
  if (bytes.length > maxBytes) errors.push("OOXML_TOO_LARGE");
  if (!ZIP_LOCAL_SIGNATURE.every((byte, index) => bytes[index] === byte)) {
    // Nothing else is worth checking once the container is not a ZIP.
    return { ok: false, errors: ["OOXML_NOT_ZIP"] };
  }

  /*
   * GUI_Plan 43 §5.2: the reader moved to `ooxmlRead.ts` and gained bounds
   * (entry count, per-part and aggregate size, compression ratio, CRC, header
   * agreement, canonical-name deduplication).
   *
   * That last one changes what this function can honestly claim. The
   * forbidden-part check below is a name comparison, and the old reader returned
   * names verbatim — so `xl\externalLinks\x.xml` or `xl/./externalLinks/x.xml`
   * slipped past a check that the application opening the file would not have
   * been fooled by. Canonicalizing first is what makes the marker list mean
   * something.
   *
   * The reader throws on a structural fault where the old one returned null.
   * This function's contract is to never throw, so the whole read is wrapped and
   * mapped back to a stable code.
   */
  let entries: OoxmlZipEntry[];
  try {
    entries = readZipEntries(bytes);
  } catch (error) {
    if (error instanceof OoxmlReadError) return { ok: false, errors: [...new Set([...errors, error.code])] };
    return { ok: false, errors: [...new Set([...errors, "OOXML_CENTRAL_DIRECTORY_UNREADABLE"])] };
  }

  const names = entries.map((entry) => entry.name);
  for (const required of REQUIRED_PARTS[kind]) {
    if (!names.includes(required)) errors.push("OOXML_REQUIRED_PART_MISSING");
  }
  if (names.some((name) => FORBIDDEN_PART_MARKERS.some((marker) => name.includes(marker)))) {
    errors.push("OOXML_FORBIDDEN_PART");
  }

  // `TargetMode="External"` is how a relationship points off the machine. The
  // writers emit only internal targets, so finding one means a regression.
  for (const entry of entries) {
    if (!entry.name.endsWith(".rels")) continue;
    const part = utf8Decoder.decode(entry.bytes);
    if (part.includes('TargetMode="External"')) errors.push("OOXML_EXTERNAL_RELATIONSHIP");
    if (/Target="(https?|ftp|file):/i.test(part)) errors.push("OOXML_REMOTE_TARGET");
  }

  return { ok: errors.length === 0, errors: [...new Set(errors)] };
}
