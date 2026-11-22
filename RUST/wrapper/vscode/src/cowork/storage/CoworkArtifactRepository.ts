/**
 * Cowork Storage — Artifact Repository
 *
 * Artifact manifest + immutable revisions + HEAD pointer with optimistic
 * concurrency. Snapshot content is hashed; HEAD update happens only after the
 * snapshot write succeeds. No vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §4.2, §6, §9, §10
 */

import { createHash } from "node:crypto";
import { access, mkdir, readdir, readFile, rm } from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic, withFileLock, createId } from "../../engine/runtime/AtomicFile.js";
import type {
  CoworkArtifactManifestV1,
  ArtifactKind,
  ExportProfile,
} from "../contracts/project.js";
import type {
  CoworkRevision,
  SaveArtifactRevisionInput,
} from "../contracts/assets.js";
import type { JsonValue } from "../contracts/common.js";
import {
  validateArtifactManifest,
  validateRevision,
  ValidationError,
} from "./validators.js";
import { sanitizeCoworkId } from "./pathSafety.js";

export class RevisionConflictError extends Error {
  constructor(
    public readonly code: string,
    message: string,
    public readonly expectedHead?: string,
    public readonly actualHead?: string,
  ) {
    super(message);
    this.name = "RevisionConflictError";
  }
}

/** What a revision-index repair actually did, for diagnostics and support bundles. */
export interface RevisionIndexRepair {
  /** Snapshot files found on disk. */
  scanned: number;
  /** Snapshots that existed but the index did not name — the recovered history. */
  recovered: number;
  /** Index entries with no snapshot behind them. */
  dropped: number;
  repaired: boolean;
  reason?: "REVISIONS_DIR_UNREADABLE";
}

export interface CreateCoworkArtifactInput {
  projectId: string;
  kind: ArtifactKind;
  name: string;
  createdByTaskId: string;
  exportProfiles?: ExportProfile[];
}

export class CoworkArtifactRepository {
  constructor(private readonly projectRoot: string) {}

  private artifactDir(artifactId: string): string {
    return path.join(this.projectRoot, "artifacts", sanitizeCoworkId(artifactId, "artifactId"));
  }

  private manifestPath(artifactId: string): string {
    return path.join(this.artifactDir(artifactId), "artifact.json");
  }

  private contentDir(artifactId: string): string {
    return path.join(this.artifactDir(artifactId), "content");
  }

  private revisionsDir(artifactId: string): string {
    return path.join(this.artifactDir(artifactId), "revisions");
  }

  private revisionIndexPath(artifactId: string): string {
    return path.join(this.revisionsDir(artifactId), "index.json");
  }

  async create(input: CreateCoworkArtifactInput): Promise<CoworkArtifactManifestV1> {
    const artifactId = createId("art");
    const now = new Date().toISOString();
    const entrypoint =
      input.kind === "document"
        ? "content/document.json"
        : input.kind === "image"
          ? "content/canvas.json"
          : "content/fileset.json";

    const manifest: CoworkArtifactManifestV1 = {
      schemaVersion: 1,
      artifactId,
      projectId: input.projectId,
      kind: input.kind,
      name: input.name,
      canonicalEntrypoint: entrypoint,
      revisionDirectory: "revisions",
      headRevisionId: undefined,
      createdByTaskId: input.createdByTaskId,
      lastModifiedByTaskId: input.createdByTaskId,
      referencedAssetIds: [],
      exportProfiles: input.exportProfiles ?? [],
      createdAt: now,
      updatedAt: now,
    };

    const dir = this.artifactDir(artifactId);
    await mkdir(this.contentDir(artifactId), { recursive: true });
    await mkdir(this.revisionsDir(artifactId), { recursive: true });
    const manifestPath = this.manifestPath(artifactId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      await writeJsonAtomic(manifestPath, manifest);
      await writeJsonAtomic(this.revisionIndexPath(artifactId), {
        schemaVersion: 1,
        revisionIds: [],
        updatedAt: now,
      });
    });
    await this.addToIndex(artifactId, now);
    return manifest;
  }

  async get(artifactId: string): Promise<CoworkArtifactManifestV1> {
    return validateArtifactManifest(await this.readJson(this.manifestPath(artifactId)));
  }

  async list(): Promise<CoworkArtifactManifestV1[]> {
    const indexPath = path.join(this.projectRoot, "artifacts", "index.json");
    let index: { artifactIds?: string[] };
    try {
      index = (await this.readJson(indexPath)) as { artifactIds?: string[] };
    } catch {
      return [];
    }
    const artifacts: CoworkArtifactManifestV1[] = [];
    for (const id of index.artifactIds ?? []) {
      try {
        sanitizeCoworkId(id, "artifactId");
        artifacts.push(await this.get(id));
      } catch {
        // Skip damaged entries.
      }
    }
    return artifacts;
  }

  /** Delete one artifact directory and its index entry, never shared assets. */
  async delete(projectId: string, artifactId: string): Promise<void> {
    sanitizeCoworkId(projectId, "projectId");
    sanitizeCoworkId(artifactId, "artifactId");
    const manifest = await this.get(artifactId);
    if (manifest.projectId !== projectId) throw new RevisionConflictError("PROJECT_SCOPE_VIOLATION", "Artifact does not belong to the requested project");
    const indexPath = path.join(this.projectRoot, "artifacts", "index.json");
    await withFileLock(`${indexPath}.lock`, async () => {
      // The directory is derived solely from the validated opaque id and is
      // removed before the index is rewritten. A failed removal leaves the
      // index untouched and therefore never hides data that still exists.
      await rm(this.artifactDir(artifactId), { recursive: true, force: false });
      let index: { artifactIds?: string[]; schemaVersion?: number; updatedAt?: string };
      try {
        index = (await this.readJson(indexPath)) as { artifactIds?: string[]; schemaVersion?: number; updatedAt?: string };
      } catch {
        index = { schemaVersion: 1, artifactIds: [] };
      }
      index.artifactIds = (index.artifactIds ?? []).filter((id) => id !== artifactId);
      index.updatedAt = new Date().toISOString();
      await writeJsonAtomic(indexPath, index);
    });
  }

  /**
   * Save an immutable revision snapshot, then atomically advance HEAD.
   * Enforces optimistic concurrency via expectedHeadRevisionId.
   */
  async saveRevision(input: SaveArtifactRevisionInput): Promise<CoworkRevision> {
    sanitizeCoworkId(input.artifactId, "artifactId");
    sanitizeCoworkId(input.projectId, "projectId");
    const manifestPath = this.manifestPath(input.artifactId);
    let revision!: CoworkRevision;

    await withFileLock(`${manifestPath}.lock`, async () => {
      const manifest = validateArtifactManifest(await this.readJson(manifestPath));

      if (input.projectId !== manifest.projectId) {
        throw new RevisionConflictError(
          "PROJECT_SCOPE_VIOLATION",
          "Artifact does not belong to the requested project",
        );
      }

      if ((input.expectedHeadRevisionId ?? undefined) !== manifest.headRevisionId) {
        throw new RevisionConflictError(
          "HEAD_CONFLICT",
          `HEAD conflict: expected ${input.expectedHeadRevisionId ?? "none"}, actual ${manifest.headRevisionId ?? "none"}`,
          input.expectedHeadRevisionId,
          manifest.headRevisionId,
        );
      }

      const revisionId = createId("rev");
      const content = JSON.stringify(input.content, null, 2);
      const contentHash = createHash("sha256").update(content, "utf8").digest("hex");
      const snapshotRel = `revisions/${revisionId}.json`;
      const snapshotAbs = path.join(this.artifactDir(input.artifactId), snapshotRel);
      const now = new Date().toISOString();

      revision = {
        revisionId,
        projectId: input.projectId,
        artifactId: input.artifactId,
        parentRevisionId: manifest.headRevisionId,
        kind: input.kind,
        createdAt: now,
        actor: input.actor,
        contentHash,
        snapshotPath: snapshotRel,
        referencedAssetIds: input.referencedAssetIds,
        summary: input.summary,
        runId: input.runId,
      };

      // 1. Write the immutable snapshot FIRST, with embedded metadata so
      // listRevisions can reconstruct the revision record without a sidecar.
      await writeJsonAtomic(snapshotAbs, {
        schemaVersion: 1,
        revisionId,
        meta: revision,
        content: input.content,
      });

      // 2. Append to revision index.
      await this.appendRevisionIndex(input.artifactId, revisionId, now);

      // 3. Advance HEAD only for canonical revisions. ai-proposal snapshots
      // are immutable review records and must never replace user-visible
      // content before an explicit apply action.
      const advancesHead = input.kind !== "ai-proposal";
      if (advancesHead) {
        manifest.headRevisionId = revisionId;
        manifest.referencedAssetIds = union(manifest.referencedAssetIds, input.referencedAssetIds);
      }
      manifest.updatedAt = now;
      await writeJsonAtomic(manifestPath, manifest);

      // 4. Update canonical content entrypoint for non-proposal revisions.
      if (advancesHead) {
        const entryAbs = path.join(this.artifactDir(input.artifactId), manifest.canonicalEntrypoint);
        await writeJsonAtomic(entryAbs, input.content);
      }
    });

    return revision;
  }

  async setHead(artifactId: string, revisionId: string): Promise<void> {
    sanitizeCoworkId(artifactId, "artifactId");
    sanitizeCoworkId(revisionId, "revisionId");
    const manifestPath = this.manifestPath(artifactId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      const manifest = validateArtifactManifest(await this.readJson(manifestPath));
      // Verify the revision exists and do not allow a review-only proposal to
      // become canonical through a direct checkout.
      const snapshot = await this.readJson(path.join(this.artifactDir(artifactId), "revisions", `${revisionId}.json`)) as Record<string, unknown>;
      const revision = this.revisionFromSnapshot(snapshot, artifactId, revisionId);
      if (revision.kind === "ai-proposal") {
        throw new RevisionConflictError("PROPOSAL_NOT_CANONICAL", "A proposal must be applied, not checked out");
      }
      const content = (snapshot as { content?: JsonValue }).content;
      if (content === undefined) throw new ValidationError("BAD_REVISION", "Revision snapshot has no content", revisionId);
      manifest.headRevisionId = revisionId;
      manifest.updatedAt = new Date().toISOString();
      await writeJsonAtomic(manifestPath, manifest);
      const entryAbs = path.join(this.artifactDir(artifactId), manifest.canonicalEntrypoint);
      await writeJsonAtomic(entryAbs, content);
    });
  }

  /**
   * History, with the index treated as a cache rather than as the record.
   *
   * The record is the snapshot files. `index.json` only names them, and it used
   * to be the single source this method consulted — so a truncated, corrupt or
   * missing index returned `[]` while every revision still sat on disk,
   * addressable by name. That is indistinguishable from "this artifact has no
   * history" to every caller, and nothing anywhere rebuilt it: the loss looked
   * total and was in fact entirely recoverable (GUI_Plan 07 §18, P0-1).
   *
   * So the directory is scanned on every read. One `readdir` beside the N
   * snapshot reads already happening here is not a measurable cost, and it is
   * what turns a damaged index into a self-healing inconvenience.
   */
  async listRevisions(artifactId: string): Promise<CoworkRevision[]> {
    sanitizeCoworkId(artifactId, "artifactId");
    const indexed = await this.readRevisionIndexIds(artifactId);
    const onDisk = await this.scanRevisionSnapshotIds(artifactId);

    // `undefined` means the directory itself could not be read — a permission
    // or I/O problem, not a damaged index. Repairing from a scan that saw
    // nothing would erase a healthy index, so this path only ever reads.
    if (onDisk === undefined) return this.loadRevisions(artifactId, indexed);

    const present = new Set(onDisk);
    const indexedSet = new Set(indexed);
    const orphans = onDisk.filter((id) => !indexedSet.has(id));
    const dangling = indexed.filter((id) => !present.has(id));
    if (orphans.length === 0 && dangling.length === 0) {
      return this.loadRevisions(artifactId, indexed);
    }

    // Chronology is what the index encodes (it is append-ordered), so recover
    // it from each snapshot's own `createdAt` rather than tacking orphans onto
    // the end — the order is what makes a revision list readable as history.
    const recovered = await this.loadRevisions(artifactId, [...indexed.filter((id) => present.has(id)), ...orphans]);
    recovered.sort(compareRevisionsChronologically);
    // Best effort: a read-only volume still gets correct results in memory.
    await this.persistRevisionIndex(artifactId, recovered.map((r) => r.revisionId)).catch(() => undefined);
    return recovered;
  }

  /**
   * Rebuild `index.json` from the snapshots on disk and report what changed.
   *
   * `listRevisions` already self-heals, but a caller that wants to *say*
   * something happened (a diagnostics screen, a support bundle) needs the
   * counts rather than a silently corrected list.
   */
  async repairRevisionIndex(artifactId: string): Promise<RevisionIndexRepair> {
    sanitizeCoworkId(artifactId, "artifactId");
    const indexed = await this.readRevisionIndexIds(artifactId);
    const onDisk = await this.scanRevisionSnapshotIds(artifactId);
    if (onDisk === undefined) {
      return { scanned: 0, recovered: 0, dropped: 0, repaired: false, reason: "REVISIONS_DIR_UNREADABLE" };
    }
    const present = new Set(onDisk);
    const indexedSet = new Set(indexed);
    const orphans = onDisk.filter((id) => !indexedSet.has(id));
    const dangling = indexed.filter((id) => !present.has(id));
    if (orphans.length === 0 && dangling.length === 0) {
      return { scanned: onDisk.length, recovered: 0, dropped: 0, repaired: false };
    }
    const revisions = await this.loadRevisions(artifactId, [...indexed.filter((id) => present.has(id)), ...orphans]);
    revisions.sort(compareRevisionsChronologically);
    await this.persistRevisionIndex(artifactId, revisions.map((r) => r.revisionId));
    return { scanned: onDisk.length, recovered: orphans.length, dropped: dangling.length, repaired: true };
  }

  /** Load the named revisions, skipping any whose snapshot cannot be read. */
  private async loadRevisions(artifactId: string, ids: readonly string[]): Promise<CoworkRevision[]> {
    const revisions: CoworkRevision[] = [];
    for (const id of ids) {
      try {
        sanitizeCoworkId(id, "revisionId");
        const snap = (await this.readJson(
          path.join(this.artifactDir(artifactId), "revisions", `${id}.json`),
        )) as Record<string, unknown>;
        // Revision metadata is stored alongside snapshot; reconstruct record.
        revisions.push(this.revisionFromSnapshot(snap, artifactId, id));
      } catch {
        // Skip damaged revision.
      }
    }
    return revisions;
  }

  private async readRevisionIndexIds(artifactId: string): Promise<string[]> {
    try {
      return await this.readRevisionIndexIdsStrict(artifactId);
    } catch {
      return [];
    }
  }

  /**
   * 색인을 읽되 **"아직 없다" 와 "지금 못 읽었다" 를 구분한다** (QA v59).
   *
   * 관대한 `readRevisionIndexIds` 는 그대로 둔다 — `listRevisions`/`repairRevisionIndex` 의
   * 읽기 쪽은 **디스크 스캔이 진실**이고 색인은 힌트라서, 읽지 못한 색인을 빈 것으로 보고
   * 스캔에서 복구하는 것이 의도된 자가 치유다.
   *
   * 엄격한 쪽이 필요한 자리는 하나다: `persistRevisionIndex` 의 **락 안 재-읽기.** 그 재-읽기는
   * 바로 위 주석이 적어 둔 대로 *"repair 가 append 와 엇갈려 방금 쓰는 리비전을 잃지 않게"*
   * 하는 것인데, 실패를 `[]` 로 삼키면 동시 append 가 재admit 되지 못하고 **그 목적이
   * 무너진다.** 읽지 못했으면 그 보장을 할 수 없으므로 쓰지 않는다.
   */
  private async readRevisionIndexIdsStrict(artifactId: string): Promise<string[]> {
    let index: { revisionIds?: unknown };
    try {
      index = (await this.readJson(this.revisionIndexPath(artifactId))) as { revisionIds?: unknown };
    } catch (error) {
      // 아직 색인이 없는 것은 정상이다 — 첫 리비전을 쓰기 전. 그 밖의 실패는 던진다.
      if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return [];
      throw error;
    }
    return Array.isArray(index.revisionIds) ? index.revisionIds.filter((id): id is string => typeof id === "string") : [];
  }

  /**
   * Snapshot ids present on disk, or `undefined` when the directory could not
   * be listed at all. The distinction matters: an empty directory authorises a
   * repair, an unreadable one must not.
   */
  private async scanRevisionSnapshotIds(artifactId: string): Promise<string[] | undefined> {
    let entries: string[];
    try {
      entries = await readdir(this.revisionsDir(artifactId));
    } catch {
      return undefined;
    }
    const ids: string[] = [];
    for (const name of entries) {
      if (name === "index.json" || !name.endsWith(".json")) continue;
      const id = name.slice(0, -".json".length);
      try {
        sanitizeCoworkId(id, "revisionId");
      } catch {
        // A file whose name is not a usable id cannot be addressed by any
        // caller, so it must not be written into an index they will trust.
        continue;
      }
      ids.push(id);
    }
    return ids;
  }

  /**
   * Rewrite the index under the same lock `saveRevision` uses, so a repair can
   * never interleave with an append and lose the revision being written.
   */
  private async persistRevisionIndex(artifactId: string, revisionIds: readonly string[]): Promise<void> {
    const manifestPath = this.manifestPath(artifactId);
    await withFileLock(`${manifestPath}.lock`, async () => {
      /*
       * Re-read inside the lock: an append may have landed between the scan and
       * here, and it must survive the repair.
       *
       * But a blind merge resurrects exactly what the repair just dropped — the
       * dangling entries — which made the repair non-idempotent and pointless
       * (caught by "an index entry whose snapshot is gone", which failed on the
       * first run of this code). So a re-read id is only re-admitted when its
       * snapshot is actually there, which distinguishes a concurrent append
       * from an entry pointing at nothing.
       */
      // QA v59: 여기서만 엄격하게 읽는다 — 읽지 못한 채로 병합하면 위 주석이 지키려는
      // "동시 append 를 잃지 않는다" 가 그대로 무너진다.
      const current = await this.readRevisionIndexIdsStrict(artifactId);
      const merged = [...revisionIds];
      const seen = new Set(merged);
      for (const id of current) {
        if (seen.has(id)) continue;
        if (!(await this.snapshotExists(artifactId, id))) continue;
        merged.push(id);
        seen.add(id);
      }
      await writeJsonAtomic(this.revisionIndexPath(artifactId), {
        schemaVersion: 1,
        revisionIds: merged,
        updatedAt: new Date().toISOString(),
      });
    });
  }

  /** Read the canonical content of a given revision (or HEAD). */
  async readRevisionContent(artifactId: string, revisionId?: string): Promise<JsonValue> {
    const manifest = await this.get(artifactId);
    const target = revisionId ?? manifest.headRevisionId;
    if (!target) {
      throw new ValidationError("NO_HEAD", `Artifact ${artifactId} has no revisions`);
    }
    sanitizeCoworkId(target, "revisionId");
    const snap = (await this.readJson(
      path.join(this.artifactDir(artifactId), "revisions", `${target}.json`),
    )) as { content?: JsonValue };
    return snap.content as JsonValue;
  }

  private revisionFromSnapshot(
    snap: Record<string, unknown>,
    artifactId: string,
    revisionId: string,
  ): CoworkRevision {
    // Revision metadata is embedded in the snapshot wrapper.
    const meta = (snap.meta ?? snap) as Record<string, unknown>;
    return validateRevision({
      revisionId,
      projectId: meta.projectId ?? "",
      artifactId,
      parentRevisionId: meta.parentRevisionId,
      kind: meta.kind ?? "manual-save",
      createdAt: meta.createdAt ?? "",
      actor: meta.actor ?? "system",
      contentHash: meta.contentHash ?? "",
      snapshotPath: `revisions/${revisionId}.json`,
      referencedAssetIds: (meta.referencedAssetIds as string[]) ?? [],
      summary: meta.summary,
      runId: meta.runId,
    });
  }

  private async appendRevisionIndex(artifactId: string, revisionId: string, now: string): Promise<void> {
    const indexPath = this.revisionIndexPath(artifactId);
    let index: { schemaVersion: number; revisionIds: string[]; updatedAt: string };
    try {
      index = (await this.readJson(indexPath)) as typeof index;
    } catch {
      index = { schemaVersion: 1, revisionIds: [], updatedAt: now };
    }
    if (!index.revisionIds.includes(revisionId)) index.revisionIds.push(revisionId);
    index.updatedAt = now;
    await writeJsonAtomic(indexPath, index);
  }

  private async addToIndex(artifactId: string, now: string): Promise<void> {
    const indexPath = path.join(this.projectRoot, "artifacts", "index.json");
    await withFileLock(`${indexPath}.lock`, async () => {
      let index: { schemaVersion: number; artifactIds: string[]; updatedAt: string };
      try {
        index = (await this.readJson(indexPath)) as typeof index;
      } catch {
        index = { schemaVersion: 1, artifactIds: [], updatedAt: now };
      }
      if (!index.artifactIds.includes(artifactId)) index.artifactIds.push(artifactId);
      index.updatedAt = now;
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async snapshotExists(artifactId: string, revisionId: string): Promise<boolean> {
    try {
      sanitizeCoworkId(revisionId, "revisionId");
      await access(path.join(this.artifactDir(artifactId), "revisions", `${revisionId}.json`));
      return true;
    } catch {
      return false;
    }
  }

  private async readJson(filePath: string): Promise<unknown> {
    const text = await readFile(filePath, "utf8");
    try {
      return JSON.parse(text);
    } catch {
      throw new ValidationError("BAD_JSON", `Invalid JSON at ${filePath}`, filePath);
    }
  }
}

/**
 * Order recovered revisions the way the index would have.
 *
 * `createdAt` is an ISO-8601 string, so lexical order is chronological. Two
 * revisions written in the same millisecond fall back to the id, which keeps
 * the result stable across repairs — an unstable order would make the repaired
 * history look different every time it is read.
 */
function compareRevisionsChronologically(a: CoworkRevision, b: CoworkRevision): number {
  if (a.createdAt !== b.createdAt) return a.createdAt < b.createdAt ? -1 : 1;
  return a.revisionId < b.revisionId ? -1 : a.revisionId > b.revisionId ? 1 : 0;
}

function union(a: string[], b: string[]): string[] {
  const set = new Set(a);
  for (const x of b) set.add(x);
  return [...set];
}
