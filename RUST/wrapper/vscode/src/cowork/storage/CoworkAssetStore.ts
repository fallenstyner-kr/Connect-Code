/**
 * Cowork Storage — Asset Store
 *
 * Asset ingress: magic-byte MIME sniffing, SHA-256 dedup, limit enforcement,
 * atomic placement into original/derived/thumbnails. Originals are immutable.
 * No vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §5; GUI_Plan/09 §4, §12
 */

import { createHash } from "node:crypto";
import { lstat, mkdir, readFile, realpath, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic, withFileLock } from "../../engine/runtime/AtomicFile.js";
import type { CoworkAsset, AssetSource, AssetProvenance, AssetLimits } from "../contracts/assets.js";
import { DEFAULT_ASSET_LIMITS } from "../contracts/assets.js";
import { validateAsset, ValidationError } from "./validators.js";
import { readImageDimensions } from "../image/import/imageImport.js";

export class AssetIngressError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "AssetIngressError";
  }
}

interface MagicSignature {
  mime: string;
  bytes: number[];
  offset?: number;
}

// Magic-byte signatures (07 §5: sniff by magic bytes, not extension).
const SIGNATURES: MagicSignature[] = [
  { mime: "image/png", bytes: [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] },
  { mime: "image/jpeg", bytes: [0xff, 0xd8, 0xff] },
  { mime: "image/webp", bytes: [0x52, 0x49, 0x46, 0x46], offset: 0 }, // RIFF....WEBP (checked below)
  { mime: "image/gif", bytes: [0x47, 0x49, 0x46, 0x38] },
  { mime: "application/pdf", bytes: [0x25, 0x50, 0x44, 0x46] },
];

export function sniffMimeType(buffer: Buffer): string | undefined {
  for (const sig of SIGNATURES) {
    const offset = sig.offset ?? 0;
    if (buffer.length < offset + sig.bytes.length) continue;
    let match = true;
    for (let i = 0; i < sig.bytes.length; i += 1) {
      if (buffer[offset + i] !== sig.bytes[i]) {
        match = false;
        break;
      }
    }
    if (match) {
      // WEBP requires "WEBP" at offset 8.
      if (sig.mime === "image/webp") {
        if (buffer.length >= 12 && Buffer.from(buffer.subarray(8, 12)).toString("ascii") === "WEBP") {
          return sig.mime;
        }
        continue;
      }
      return sig.mime;
    }
  }
  return undefined;
}

export interface IngestAssetInput {
  /** Raw bytes already read into memory (caller enforced IPC size cap). */
  data: Buffer;
  originalName: string;
  source: AssetSource;
  parentAssetIds?: string[];
  provenance?: AssetProvenance;
  width?: number;
  height?: number;
}

export class CoworkAssetStore {
  private readonly limits: AssetLimits;

  constructor(
    private readonly projectRoot: string,
    limits: Partial<AssetLimits> = {},
  ) {
    this.limits = { ...DEFAULT_ASSET_LIMITS, ...limits };
  }

  private assetsDir(): string {
    return path.join(this.projectRoot, "assets");
  }

  private indexPath(): string {
    return path.join(this.assetsDir(), "index.json");
  }

  /**
   * Validate, hash, dedup and atomically place an asset. Returns the existing
   * asset record if the same SHA-256 is already stored (dedup).
   */
  async ingest(input: IngestAssetInput): Promise<CoworkAsset> {
    const { data } = input;

    if (data.byteLength === 0) {
      throw new AssetIngressError("EMPTY", "Asset data is empty");
    }
    if (data.byteLength > this.limits.maxSingleBytes) {
      throw new AssetIngressError(
        "TOO_LARGE",
        `Asset exceeds max single size (${this.limits.maxSingleBytes} bytes)`,
      );
    }

    const mime = sniffMimeType(data);
    if (!mime) {
      throw new AssetIngressError("UNKNOWN_MIME", "Could not determine MIME type from magic bytes");
    }

    // Never trust caller-supplied dimensions for raster assets.  A valid
    // magic byte with a truncated/malformed header must fail closed rather
    // than bypassing decoded-dimension and pixel ceilings.
    let dimensions = input.width && input.height ? { width: input.width, height: input.height } : undefined;
    if (mime.startsWith("image/")) {
      try {
        const detected = readImageDimensions(data, mime);
        if (!Number.isInteger(detected.width) || !Number.isInteger(detected.height) || detected.width <= 0 || detected.height <= 0) {
          throw new AssetIngressError("INVALID_IMAGE_DIMENSIONS", "Image header does not contain valid dimensions");
        }
        if (dimensions && (dimensions.width !== detected.width || dimensions.height !== detected.height)) {
          throw new AssetIngressError("IMAGE_DIMENSIONS_MISMATCH", "Caller dimensions do not match the image header");
        }
        dimensions = detected;
      } catch (error) {
        if (error instanceof AssetIngressError) throw error;
        throw new AssetIngressError("INVALID_IMAGE_DIMENSIONS", "Image header could not be parsed safely");
      }
    }

    if (dimensions) {
      const pixels = dimensions.width * dimensions.height;
      // Both ceilings name the number that was exceeded. "Too large" alone
      // leaves the user guessing whether to crop, downscale, or recompress —
      // and these are three different limits with three different answers.
      if (dimensions.width > this.limits.maxDecodedDimension || dimensions.height > this.limits.maxDecodedDimension) {
        throw new AssetIngressError(
          "DIMENSION_TOO_LARGE",
          `Image dimension ${dimensions.width}x${dimensions.height} exceeds the ${this.limits.maxDecodedDimension}px per-side limit`,
        );
      }
      if (pixels > this.limits.maxTotalPixels) {
        throw new AssetIngressError(
          "PIXELS_TOO_LARGE",
          `Image has ${pixels} pixels, over the ${this.limits.maxTotalPixels} total-pixel limit`,
        );
      }
    }

    const sha256 = createHash("sha256").update(data).digest("hex");

    // Dedup: if an asset with this hash exists, return it.
    const existing = await this.findByHash(sha256);
    if (existing) return existing;

    const assetId = `asset_${sha256.slice(0, 16)}_${Date.now().toString(36)}`;
    const ext = extensionFor(mime);
    const subdir = input.source === "generated" || input.source === "derived" ? "derived" : "original";
    const relativePath = `${subdir}/${assetId}${ext}`;
    const absPath = path.join(this.assetsDir(), relativePath);

    await mkdir(path.dirname(absPath), { recursive: true });
    await this.assertWritableAssetPath(absPath);

    // Atomic placement: write temp then rename.
    const tmp = `${absPath}.${process.pid}.${Date.now()}.tmp`;
    try {
      await writeFile(tmp, data);
      await rename(tmp, absPath);
    } catch (error) {
      await unlink(tmp).catch(() => undefined);
      throw error;
    }

    const asset: CoworkAsset = {
      assetId,
      mediaType: mime,
      originalName: sanitizeFileName(input.originalName),
      relativePath,
      byteLength: data.byteLength,
      sha256,
      width: dimensions?.width,
      height: dimensions?.height,
      createdAt: new Date().toISOString(),
      source: input.source,
      parentAssetIds: input.parentAssetIds,
      provenance: input.provenance,
    };

    try {
      await this.addToIndex(asset);
    } catch (error) {
      // Index/quota failure must not leave an unreferenced immutable file.
      await unlink(absPath).catch(() => undefined);
      throw error;
    }
    return asset;
  }

  async get(assetId: string): Promise<CoworkAsset> {
    const index = await this.readIndex();
    const found = index.assets.find((a) => a.assetId === assetId);
    if (!found) {
      throw new ValidationError("NOT_FOUND", `Asset not found: ${assetId}`, "assetId");
    }
    return validateAsset(found);
  }

  /** Read-only project asset inventory for the Cowork file browser. */
  async list(): Promise<CoworkAsset[]> {
    const index = await this.readIndex();
    return index.assets.flatMap((asset) => {
      try { return [validateAsset(asset)]; } catch { return []; }
    });
  }

  /** Delete an unreferenced asset and remove its index entry atomically. */
  async delete(assetId: string): Promise<void> {
    const indexPath = this.indexPath();
    await withFileLock(`${indexPath}.lock`, async () => {
      const index = await this.readIndex();
      const found = index.assets.find((asset) => asset.assetId === assetId);
      if (!found) throw new ValidationError("NOT_FOUND", `Asset not found: ${assetId}`, "assetId");
      const asset = validateAsset(found);
      const absolute = await this.resolveExistingPath(asset);
      await unlink(absolute);
      index.assets = index.assets.filter((candidate) => candidate.assetId !== assetId);
      index.updatedAt = new Date().toISOString();
      await writeJsonAtomic(indexPath, index);
    });
  }

  /** Absolute filesystem path for an asset (agent-side only). */
  resolvePath(asset: CoworkAsset): string {
    const checked = validateAsset(asset);
    const assetsRoot = path.resolve(this.assetsDir());
    const candidate = path.resolve(assetsRoot, checked.relativePath.replace(/\//g, path.sep));
    if (!isContainedPath(assetsRoot, candidate)) {
      throw new AssetIngressError("PATH_ESCAPE", "Asset path escapes the project asset directory");
    }
    return candidate;
  }

  /**
   * Resolve a persisted asset for a sensitive read.  A lexical `../` check is
   * insufficient on Windows and POSIX because an assets subdirectory may be a
   * symlink/junction.  Check the real paths and require a regular file before
   * a provider, preview protocol, or export can consume it.
   */
  async resolveExistingPath(asset: CoworkAsset): Promise<string> {
    const candidate = this.resolvePath(asset);
    const assetsRoot = this.assetsDir();
    const [rootEntry, candidateEntry] = await Promise.all([lstat(assetsRoot), lstat(candidate)]);
    if (rootEntry.isSymbolicLink() || candidateEntry.isSymbolicLink() || !candidateEntry.isFile()) {
      throw new AssetIngressError("ASSET_NOT_REGULAR_FILE", "Asset must be a regular file within the project asset directory");
    }
    const [rootReal, candidateReal] = await Promise.all([realpath(assetsRoot), realpath(candidate)]);
    if (!isContainedPath(rootReal, candidateReal)) {
      throw new AssetIngressError("PATH_ESCAPE", "Asset path resolves outside the project asset directory");
    }
    const resolvedEntry = await stat(candidateReal);
    if (!resolvedEntry.isFile()) {
      throw new AssetIngressError("ASSET_NOT_REGULAR_FILE", "Asset must resolve to a regular file");
    }
    return candidateReal;
  }

  async readBytes(asset: CoworkAsset): Promise<Buffer> {
    const checked = validateAsset(asset);
    const bytes = await readFile(await this.resolveExistingPath(checked));
    if (bytes.byteLength !== checked.byteLength) {
      throw new AssetIngressError("ASSET_SIZE_MISMATCH", "Asset bytes do not match the indexed byte length");
    }
    const digest = createHash("sha256").update(bytes).digest("hex");
    if (digest !== checked.sha256) {
      throw new AssetIngressError("ASSET_HASH_MISMATCH", "Asset bytes do not match the indexed digest");
    }
    return bytes;
  }

  private async assertWritableAssetPath(candidate: string): Promise<void> {
    const assetsRoot = this.assetsDir();
    const parent = path.dirname(candidate);
    const [rootEntry, parentEntry] = await Promise.all([lstat(assetsRoot), lstat(parent)]);
    if (rootEntry.isSymbolicLink() || parentEntry.isSymbolicLink()) {
      throw new AssetIngressError("ASSET_PATH_SYMLINK", "Asset storage cannot use a symbolic link or junction");
    }
    const [rootReal, parentReal] = await Promise.all([realpath(assetsRoot), realpath(parent)]);
    if (!isContainedPath(rootReal, parentReal)) {
      throw new AssetIngressError("PATH_ESCAPE", "Asset storage path resolves outside the project asset directory");
    }
  }

  private async findByHash(sha256: string): Promise<CoworkAsset | undefined> {
    const index = await this.readIndex();
    const found = index.assets.find((a) => a.sha256 === sha256);
    return found ? validateAsset(found) : undefined;
  }

  private async addToIndex(asset: CoworkAsset): Promise<void> {
    const indexPath = this.indexPath();
    await withFileLock(`${indexPath}.lock`, async () => {
      const index = await this.readIndex();
      if (index.assets.length >= this.limits.maxAssetsPerProject) {
        throw new AssetIngressError("TOO_MANY_ASSETS", "Asset count limit reached");
      }
      const totalBytes = index.assets.reduce((sum, a) => sum + a.byteLength, 0) + asset.byteLength;
      if (totalBytes > this.limits.maxTotalBytesPerProject) {
        throw new AssetIngressError("QUOTA_EXCEEDED", "Project asset quota exceeded");
      }
      index.assets.push(asset);
      index.updatedAt = new Date().toISOString();
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async readIndex(): Promise<{ schemaVersion: number; assets: CoworkAsset[]; updatedAt: string }> {
    try {
      const text = await readFile(this.indexPath(), "utf8");
      const parsed = JSON.parse(text) as { schemaVersion: number; assets: CoworkAsset[]; updatedAt: string };
      if (!Array.isArray(parsed.assets)) parsed.assets = [];
      return parsed;
    } catch {
      return { schemaVersion: 1, assets: [], updatedAt: new Date().toISOString() };
    }
  }
}

function extensionFor(mime: string): string {
  switch (mime) {
    case "image/png": return ".png";
    case "image/jpeg": return ".jpg";
    case "image/webp": return ".webp";
    case "image/gif": return ".gif";
    case "application/pdf": return ".pdf";
    default: return ".bin";
  }
}

function sanitizeFileName(name: string): string {
  return name
    .replace(/[<>:"/\\|?*\u0000-\u001f]/g, "_")
    .slice(0, 200) || "asset";
}

function isContainedPath(root: string, target: string): boolean {
  const relative = path.relative(root, target);
  return relative.length > 0 && relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}
