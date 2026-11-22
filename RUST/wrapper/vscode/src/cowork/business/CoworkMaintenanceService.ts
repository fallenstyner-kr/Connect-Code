/**
 * Cowork storage diagnostics and cleanup (GUI_Plan 07 §18.12, COW-STORE-007).
 *
 * The gap this closes: **the ingress side was capped and the recovery side did
 * not exist.** `AssetLimits` refuses an oversized upload, so no single write can
 * be large — but nothing ever removed anything, so a project grew in one
 * direction forever. There was no way to see where the bytes went, no retention
 * for proposals nobody applied, and no way to reclaim the assets those
 * proposals had pulled in.
 *
 * Three operations, deliberately separated:
 *
 * - `diagnose()` — read-only. Where the bytes are, per project.
 * - `planCleanup()` — read-only. What *would* go and how much that frees.
 * - `runCleanup()` — deletes, **recomputing the plan from scratch first**.
 *
 * That last point is the whole safety argument and is why `runCleanup` does not
 * accept a plan object. A plan is a snapshot of a reference graph; between
 * showing it to a user and their pressing the button, an agent run can save a
 * revision that references an asset the plan had marked unreferenced. Deleting
 * from the stale plan would break a revision that is now live. So the plan the
 * user sees is advisory, and the plan that executes is recomputed under the
 * project write lease (§18.12 "정리 전 참조 그래프 재계산").
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { readdir, rm, stat } from "node:fs/promises";
import * as path from "node:path";
import type { CoworkProposalRecord } from "../contracts/assets.js";
import { CoworkArtifactRepository } from "../storage/CoworkArtifactRepository.js";
import { CoworkAssetStore } from "../storage/CoworkAssetStore.js";
import { CoworkThumbnailStore } from "../storage/CoworkThumbnailStore.js";
import { CoworkProposalService } from "./CoworkProposalService.js";

/**
 * What may be reclaimed, and after how long.
 *
 * Defaults are conservative on purpose: only proposals the user explicitly
 * turned down are ever old enough to go, and revision pruning is **off**
 * (`0` = keep everything). A retention policy that quietly deletes a user's
 * document history is the kind of feature that gets discovered the day someone
 * needs an old version.
 */
export interface CoworkRetentionPolicy {
  /** Days a rejected/conflicted proposal is kept before it may be cleaned. */
  proposalRetentionDays: number;
  /**
   * Manual revisions to keep per artifact, newest first. `0` disables revision
   * pruning entirely, which is the default. HEAD is never a candidate no
   * matter what this says.
   */
  keepRevisionsPerArtifact: number;
}

export const DEFAULT_RETENTION: CoworkRetentionPolicy = {
  proposalRetentionDays: 30,
  keepRevisionsPerArtifact: 0,
};

/** Per-project usage, and enough breakdown to answer "why is it this big". */
export interface CoworkStorageDiagnostics {
  projectId: string;
  artifactCount: number;
  revisionCount: number;
  revisionBytes: number;
  assetCount: number;
  assetBytes: number;
  proposalCount: number;
  /** Counts by proposal status — the unapplied ones are the reclaimable part. */
  proposalsByStatus: Record<string, number>;
  /** Everything under the project root, including files none of the above own. */
  totalBytes: number;
  /**
   * The regenerable thumbnail / preview cache (GUI_Plan 07 §5·§8, 21 §477).
   *
   * Broken out because it answers a different question from the rest: these
   * bytes are reclaimable at any moment at the cost of one redraw, so a user
   * looking at a large number here is looking at the cheapest thing to delete —
   * not at data.
   */
  cacheBytes: number;
}

export type CleanupCandidateKind = "proposal" | "revision" | "asset";

export interface CoworkCleanupCandidate {
  kind: CleanupCandidateKind;
  id: string;
  artifactId?: string;
  bytes: number;
  /** Shown to the user; says which rule selected this, never a bare code. */
  reason: string;
}

export interface CoworkCleanupPlan {
  projectId: string;
  candidates: CoworkCleanupCandidate[];
  reclaimableBytes: number;
  /**
   * Assets that looked unused but are still referenced by a surviving revision.
   *
   * Reported rather than silently omitted: "왜 이건 안 지워지나"는 사용자가
   * 실제로 묻는 질문이고, 답이 없으면 정리 기능은 신뢰받지 못한다.
   */
  retainedByReference: string[];
}

export interface CoworkCleanupResult {
  plan: CoworkCleanupPlan;
  deleted: CoworkCleanupCandidate[];
  /** Candidates that could not be removed, with the reason. Never throws for one file. */
  failed: Array<{ candidate: CoworkCleanupCandidate; error: string }>;
  freedBytes: number;
}

/** Sum of every regular file under `dir`. Missing directory counts as zero. */
async function directoryBytes(dir: string): Promise<number> {
  let total = 0;
  // The element type is spelled out rather than inferred from `readdir`: the
  // desktop workspace resolves `Dirent` with a different generic parameter, and
  // the inferred form does not typecheck under both projects.
  let entries: Array<{ name: string; isDirectory(): boolean; isFile(): boolean }>;
  try {
    entries = await readdir(dir, { withFileTypes: true });
  } catch {
    return 0;
  }
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      total += await directoryBytes(full);
      continue;
    }
    if (!entry.isFile()) continue;
    try {
      total += (await stat(full)).size;
    } catch {
      // A file that vanished mid-walk contributes nothing; a diagnostics read
      // must never fail because the agent was writing at the same moment.
    }
  }
  return total;
}

async function fileBytes(file: string): Promise<number> {
  try {
    return (await stat(file)).size;
  } catch {
    return 0;
  }
}

export class CoworkMaintenanceService {
  private readonly artifacts: CoworkArtifactRepository;
  private readonly assets: CoworkAssetStore;
  private readonly proposals: CoworkProposalService;
  private readonly thumbnails: CoworkThumbnailStore;

  constructor(
    private readonly projectId: string,
    private readonly projectRoot: string,
  ) {
    this.artifacts = new CoworkArtifactRepository(projectRoot);
    this.assets = new CoworkAssetStore(projectRoot);
    this.proposals = new CoworkProposalService(projectRoot);
    this.thumbnails = new CoworkThumbnailStore(projectRoot);
  }

  /** Where the bytes are. Reads only; safe to call while a run is in flight. */
  async diagnose(): Promise<CoworkStorageDiagnostics> {
    const artifacts = await this.artifacts.list();
    const assets = await this.assets.list();

    let revisionCount = 0;
    let revisionBytes = 0;
    let proposalCount = 0;
    const proposalsByStatus: Record<string, number> = {};

    for (const artifact of artifacts) {
      const revisions = await this.artifacts.listRevisions(artifact.artifactId);
      revisionCount += revisions.length;
      revisionBytes += await directoryBytes(path.join(this.projectRoot, "artifacts", artifact.artifactId, "revisions"));
      for (const proposal of await this.safeProposals(artifact.artifactId)) {
        proposalCount += 1;
        proposalsByStatus[proposal.status] = (proposalsByStatus[proposal.status] ?? 0) + 1;
      }
    }

    return {
      projectId: this.projectId,
      artifactCount: artifacts.length,
      revisionCount,
      revisionBytes,
      assetCount: assets.length,
      assetBytes: assets.reduce((sum, asset) => sum + asset.byteLength, 0),
      proposalCount,
      proposalsByStatus,
      totalBytes: await directoryBytes(this.projectRoot),
      cacheBytes: await this.thumbnails.totalBytes(),
    };
  }

  /**
   * What cleanup would remove, without removing it.
   *
   * Order matters and is the substance of the reference-graph requirement:
   * proposals and revisions are selected first, then the surviving revisions
   * are re-read to build the live asset reference set, and only assets absent
   * from that set become candidates. Selecting assets first would delete
   * something a revision that is *also* being kept still points at.
   */
  async planCleanup(policy: CoworkRetentionPolicy = DEFAULT_RETENTION): Promise<CoworkCleanupPlan> {
    const candidates: CoworkCleanupCandidate[] = [];
    const artifacts = await this.artifacts.list();
    /** Revision ids that will be gone after this plan runs. */
    const doomedRevisions = new Set<string>();

    for (const artifact of artifacts) {
      const revisions = await this.artifacts.listRevisions(artifact.artifactId);
      const byId = new Map(revisions.map((revision) => [revision.revisionId, revision]));
      const head = artifact.headRevisionId;

      // ── Proposals the user turned down, past their retention window.
      const cutoff = Date.now() - policy.proposalRetentionDays * 24 * 60 * 60 * 1000;
      for (const proposal of await this.safeProposals(artifact.artifactId)) {
        if (proposal.status !== "rejected" && proposal.status !== "conflict") continue;
        const updated = Date.parse(proposal.updatedAt || proposal.createdAt);
        if (Number.isFinite(updated) && updated > cutoff) continue;
        const snapshot = byId.get(proposal.proposalRevisionId);
        // A proposal's own snapshot revision goes with it — it is unreachable
        // from HEAD by construction, which is what made it reviewable.
        const bytes = (await fileBytes(this.proposalFile(artifact.artifactId, proposal.proposalId)))
          + (snapshot ? await fileBytes(path.join(this.projectRoot, "artifacts", artifact.artifactId, snapshot.snapshotPath)) : 0);
        if (snapshot && snapshot.revisionId !== head) doomedRevisions.add(snapshot.revisionId);
        candidates.push({
          kind: "proposal",
          id: proposal.proposalId,
          artifactId: artifact.artifactId,
          bytes,
          reason: `적용하지 않은 제안 (${proposal.status}) — 보존 기간 ${policy.proposalRetentionDays}일 경과`,
        });
      }

      // ── Old revisions, only when the policy is explicitly turned on.
      if (policy.keepRevisionsPerArtifact > 0) {
        const prunable = revisions
          .filter((revision) => revision.revisionId !== head && !doomedRevisions.has(revision.revisionId))
          .sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt))
          .slice(policy.keepRevisionsPerArtifact);
        for (const revision of prunable) {
          doomedRevisions.add(revision.revisionId);
          candidates.push({
            kind: "revision",
            id: revision.revisionId,
            artifactId: artifact.artifactId,
            bytes: await fileBytes(path.join(this.projectRoot, "artifacts", artifact.artifactId, revision.snapshotPath)),
            reason: `아티팩트당 ${policy.keepRevisionsPerArtifact}개 보관 정책을 초과한 이전 버전`,
          });
        }
      }
    }

    // ── Reference graph, recomputed over the revisions that SURVIVE.
    const referenced = new Set<string>();
    for (const artifact of artifacts) {
      for (const revision of await this.artifacts.listRevisions(artifact.artifactId)) {
        if (doomedRevisions.has(revision.revisionId)) continue;
        for (const assetId of revision.referencedAssetIds) referenced.add(assetId);
      }
    }

    const retainedByReference: string[] = [];
    for (const asset of await this.assets.list()) {
      if (referenced.has(asset.assetId)) {
        retainedByReference.push(asset.assetId);
        continue;
      }
      candidates.push({
        kind: "asset",
        id: asset.assetId,
        bytes: asset.byteLength,
        reason: "남아 있는 어떤 버전도 참조하지 않는 자산",
      });
    }

    return {
      projectId: this.projectId,
      candidates,
      reclaimableBytes: candidates.reduce((sum, candidate) => sum + candidate.bytes, 0),
      retainedByReference,
    };
  }

  /**
   * Delete what the policy allows — after recomputing the plan.
   *
   * The recomputation is not a formality. Between a user reading a plan and
   * acting on it, an agent can save a revision that references an asset the
   * plan called unreferenced; executing the stale plan would break the new
   * revision. The caller therefore hands over a *policy*, never a plan.
   *
   * A single failed deletion is reported, not thrown: a locked file must not
   * abandon the rest of the sweep half-done.
   */
  async runCleanup(policy: CoworkRetentionPolicy = DEFAULT_RETENTION): Promise<CoworkCleanupResult> {
    const plan = await this.planCleanup(policy);
    const deleted: CoworkCleanupCandidate[] = [];
    const failed: Array<{ candidate: CoworkCleanupCandidate; error: string }> = [];

    // Proposals and their snapshots first, then assets: the asset list was
    // computed against the post-proposal-removal reference graph, so removing
    // them in the other order would briefly leave a revision pointing at a
    // deleted asset.
    for (const candidate of plan.candidates) {
      try {
        await this.remove(candidate);
        deleted.push(candidate);
      } catch (error) {
        failed.push({ candidate, error: error instanceof Error ? error.message : String(error) });
      }
    }

    /*
     * Sweep the derived cache last, after the asset index reflects the
     * deletions (GUI_Plan 21 §477).
     *
     * Not a plan candidate, on purpose. The preview promises what will be
     * *deleted*, and a thumbnail is not data — it is a copy of something the
     * app can draw again. Listing "자산 3건, 썸네일 3건" would double-count the
     * same decision and make the number the user reads meaningless.
     *
     * Its bytes are still counted in `freedBytes`, because that number answers
     * "how much did this give back", and the answer includes them.
     */
    const surviving = new Set((await this.assets.list().catch(() => [])).map((asset) => asset.assetId));
    const cache = await this.thumbnails.prune(undefined, surviving).catch(() => ({ deleted: 0, freedBytes: 0 }));

    return {
      plan,
      deleted,
      failed,
      freedBytes: deleted.reduce((sum, candidate) => sum + candidate.bytes, 0) + cache.freedBytes,
    };
  }

  private async remove(candidate: CoworkCleanupCandidate): Promise<void> {
    if (candidate.kind === "asset") {
      await this.assets.delete(candidate.id);
      return;
    }
    if (!candidate.artifactId) throw new Error("candidate is missing its artifactId");
    if (candidate.kind === "proposal") {
      await rm(this.proposalFile(candidate.artifactId, candidate.id), { force: true });
      return;
    }
    await rm(path.join(this.projectRoot, "artifacts", candidate.artifactId, "revisions", `${candidate.id}.json`), { force: true });
  }

  private proposalFile(artifactId: string, proposalId: string): string {
    return path.join(this.projectRoot, "artifacts", artifactId, "proposals", `${proposalId}.json`);
  }

  /** An artifact with no proposals directory is normal, not an error. */
  private async safeProposals(artifactId: string): Promise<CoworkProposalRecord[]> {
    return this.proposals.list(artifactId).catch(() => [] as CoworkProposalRecord[]);
  }
}
