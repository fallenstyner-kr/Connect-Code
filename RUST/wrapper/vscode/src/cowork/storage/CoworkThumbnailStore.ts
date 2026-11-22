/**
 * Cowork Storage — thumbnail and canvas-preview cache (GUI_Plan 07 §5·§8·§18.6,
 * 09 §12, 21 §469·§477).
 *
 * The re-verification found the `assets/thumbnails/` directory being created
 * and never written to, and no `preview.png` anywhere: every list screen loaded
 * the full-size original for each tile, so a project with fifty photographs
 * decoded fifty photographs to draw fifty 160-pixel squares.
 *
 * Three rules this file exists to keep:
 *
 * 1. **A cache miss is never an error.** `ensure` returns `undefined` when a
 *    thumbnail cannot be produced, and ingest is not told. GUI_Plan 07 §5.7
 *    says a failed thumbnail is not a failed ingest, and the way that gets
 *    violated is a `throw` three layers down.
 * 2. **A stale hit is worse than a miss.** Assets are content-addressed and
 *    immutable, so their thumbnails key on `assetId` and cannot go stale. A
 *    canvas preview *can* — so it records the revision it was drawn from and a
 *    mismatch counts as a miss rather than as a picture of the wrong thing.
 * 3. **The cache is disposable and bounded.** `prune` evicts least-recently-used
 *    entries; everything here regenerates. Nothing in this directory is ever
 *    the only copy of anything.
 *
 * Rasterisation is injected. This module has no decoder and must not import
 * one — the host that has a codec (Electron's compositor, in this app) passes
 * one in, which is the same split the raster exporter uses.
 */

import { mkdir, readFile, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { CoworkAsset } from "../contracts/assets.js";

/**
 * Longest edge of a cached thumbnail, in pixels.
 *
 * Part of the file name on purpose: changing this constant invalidates every
 * cached thumbnail by making the old ones unreachable, instead of leaving a
 * directory of correctly-named pictures at the wrong size.
 */
export const THUMBNAIL_MAX_EDGE = 320;

/** How large the thumbnail directory may grow before LRU eviction (21 §477). */
export const DEFAULT_THUMBNAIL_CACHE_BYTES = 64 * 1024 * 1024;

/**
 * Turn source image bytes into PNG bytes no larger than `maxEdge` per side.
 *
 * Returning `undefined` means "this host cannot render that format" — a GIF on
 * a build with no GIF decoder, say. It is an ordinary answer, not a failure.
 */
export type ThumbnailRasterizer = (
  input: { bytes: Uint8Array; mediaType: string; maxEdge: number },
) => Promise<Uint8Array | undefined>;

/** What a cached canvas preview records about itself. */
interface PreviewSidecar {
  revisionId: string;
  createdAt: string;
}

export class CoworkThumbnailStore {
  constructor(private readonly projectRoot: string) {}

  private dir(): string {
    return path.join(this.projectRoot, "assets", "thumbnails");
  }

  /** Content-addressed and immutable, so the name alone is the cache key. */
  fileFor(assetId: string): string {
    return path.join(this.dir(), `${assetId}_${THUMBNAIL_MAX_EDGE}.png`);
  }

  /** The cached thumbnail's path, or `undefined` if there is not one. */
  async peek(assetId: string): Promise<string | undefined> {
    const file = this.fileFor(assetId);
    const info = await stat(file).catch(() => undefined);
    return info?.isFile() && info.size > 0 ? file : undefined;
  }

  /**
   * The thumbnail for this asset, generating it if the cache is cold.
   *
   * Never throws. A caller in an ingest path or a list-building loop has to be
   * able to write `await ensure(...)` without a try/catch, or the "a thumbnail
   * failure is not an ingest failure" rule survives only as long as everyone
   * remembers it.
   */
  async ensure(
    asset: CoworkAsset,
    readBytes: () => Promise<Uint8Array>,
    rasterize: ThumbnailRasterizer,
  ): Promise<string | undefined> {
    if (!asset.mediaType.startsWith("image/")) return undefined;
    const cached = await this.peek(asset.assetId);
    if (cached) return cached;
    try {
      const png = await rasterize({
        bytes: await readBytes(),
        mediaType: asset.mediaType,
        maxEdge: THUMBNAIL_MAX_EDGE,
      });
      if (!png || png.byteLength === 0) return undefined;
      return await this.write(asset.assetId, png);
    } catch {
      // Deliberately swallowed — see the rule above. The list simply shows the
      // original, which is the behaviour that existed before this cache.
      return undefined;
    }
  }

  /** Place a thumbnail atomically; returns its path. */
  async write(assetId: string, png: Uint8Array): Promise<string> {
    const file = this.fileFor(assetId);
    await mkdir(path.dirname(file), { recursive: true });
    const tmp = `${file}.${process.pid}.${Date.now()}.tmp`;
    try {
      await writeFile(tmp, png);
      await rename(tmp, file);
    } catch (error) {
      await unlink(tmp).catch(() => undefined);
      throw error;
    }
    return file;
  }

  /** Drop one asset's thumbnail — used when the asset itself is deleted. */
  async forget(assetId: string): Promise<void> {
    await unlink(this.fileFor(assetId)).catch(() => undefined);
  }

  async totalBytes(): Promise<number> {
    let total = 0;
    for (const entry of await this.entries()) total += entry.bytes;
    return total;
  }

  /**
   * Evict the oldest thumbnails until the directory fits (21 §477).
   *
   * Oldest-written, not least-recently-*used*: access time is unavailable on a
   * volume mounted `noatime` and unreliable everywhere else, and reading it on
   * every list render would cost a `stat` per tile to serve a cache that exists
   * to avoid IO. What matters here is that the directory is bounded and that
   * eviction costs one redraw — not that the victim is optimal.
   *
   * `knownAssetIds`, when given, evicts thumbnails whose asset is gone first.
   * Those can never be hit again, so they are free to reclaim.
   */
  async prune(
    maxBytes = DEFAULT_THUMBNAIL_CACHE_BYTES,
    knownAssetIds?: ReadonlySet<string>,
  ): Promise<{ deleted: number; freedBytes: number }> {
    const entries = await this.entries();
    let total = entries.reduce((sum, entry) => sum + entry.bytes, 0);
    let deletedOrphans = 0;
    let freedOrphans = 0;
    if (knownAssetIds) {
      for (const entry of entries.filter((candidate) => !knownAssetIds.has(candidate.assetId))) {
        if (await unlink(entry.file).then(() => true).catch(() => false)) {
          total -= entry.bytes;
          freedOrphans += entry.bytes;
          deletedOrphans += 1;
          entry.bytes = 0;
        }
      }
    }
    if (total <= maxBytes) return { deleted: deletedOrphans, freedBytes: freedOrphans };
    entries.sort((a, b) => a.usedAt - b.usedAt);
    let deleted = deletedOrphans;
    let freedBytes = freedOrphans;
    for (const entry of entries) {
      if (total <= maxBytes) break;
      if (entry.bytes === 0) continue; // already reclaimed as an orphan
      // A file that vanished under us is already evicted; not an error.
      if (await unlink(entry.file).then(() => true).catch(() => false)) {
        total -= entry.bytes;
        freedBytes += entry.bytes;
        deleted += 1;
      }
    }
    return { deleted, freedBytes };
  }

  private async entries(): Promise<Array<{ file: string; assetId: string; bytes: number; usedAt: number }>> {
    const names: string[] = await readdir(this.dir()).catch(() => []);
    const suffix = `_${THUMBNAIL_MAX_EDGE}.png`;
    const out: Array<{ file: string; assetId: string; bytes: number; usedAt: number }> = [];
    for (const name of names) {
      // Anything not matching the current naming scheme is from a previous
      // `THUMBNAIL_MAX_EDGE` and is unreachable, so it is reported with an
      // assetId no index can contain and gets swept as an orphan.
      if (!name.endsWith(".png")) continue;
      const file = path.join(this.dir(), name);
      const info = await stat(file).catch(() => undefined);
      if (!info?.isFile()) continue;
      const assetId = name.endsWith(suffix) ? name.slice(0, -suffix.length) : ` stale:${name}`;
      out.push({ file, assetId, bytes: info.size, usedAt: info.mtimeMs });
    }
    return out;
  }

  // --- Canvas preview (GUI_Plan 07 §8) ------------------------------------

  private previewDir(artifactId: string): string {
    return path.join(this.projectRoot, "artifacts", artifactId, "content");
  }

  previewFile(artifactId: string): string {
    return path.join(this.previewDir(artifactId), "preview.png");
  }

  /**
   * The cached preview for this exact revision, or nothing.
   *
   * The sidecar is what makes a hit trustworthy. `preview.png` is a fixed name
   * — 07 §8 spells it — so without something recording which revision produced
   * it, a canvas edited five times would keep showing the first version and the
   * cache would look like a rendering bug.
   */
  async readPreview(artifactId: string, revisionId: string): Promise<string | undefined> {
    const sidecar = await readFile(`${this.previewFile(artifactId)}.json`, "utf8").catch(() => undefined);
    if (!sidecar) return undefined;
    try {
      const parsed = JSON.parse(sidecar) as PreviewSidecar;
      if (parsed.revisionId !== revisionId) return undefined;
    } catch {
      return undefined;
    }
    const info = await stat(this.previewFile(artifactId)).catch(() => undefined);
    return info?.isFile() && info.size > 0 ? this.previewFile(artifactId) : undefined;
  }

  /**
   * Cache a canvas preview.
   *
   * The image is written first and the sidecar second, so an interrupted write
   * leaves a preview nobody will use rather than a claim about a picture that
   * is not there. 21 §469 makes this cache explicitly not autosave-worthy: it
   * is regenerable, and losing it costs one redraw.
   */
  async writePreview(artifactId: string, revisionId: string, png: Uint8Array): Promise<string> {
    const file = this.previewFile(artifactId);
    await mkdir(path.dirname(file), { recursive: true });
    const tmp = `${file}.${process.pid}.${Date.now()}.tmp`;
    try {
      await writeFile(tmp, png);
      await rename(tmp, file);
    } catch (error) {
      await unlink(tmp).catch(() => undefined);
      throw error;
    }
    const sidecar: PreviewSidecar = { revisionId, createdAt: new Date().toISOString() };
    await writeFile(`${file}.json`, JSON.stringify(sidecar), "utf8");
    return file;
  }

  /** Forget a canvas preview — both halves, so no orphan claim survives. */
  async forgetPreview(artifactId: string): Promise<void> {
    await unlink(this.previewFile(artifactId)).catch(() => undefined);
    await unlink(`${this.previewFile(artifactId)}.json`).catch(() => undefined);
  }
}
