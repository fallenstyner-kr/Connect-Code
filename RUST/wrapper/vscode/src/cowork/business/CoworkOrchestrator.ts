/**
 * Cowork Business — Orchestrator (facade)
 *
 * Wires the storage layer (CoworkStore) and the business services into a
 * single high-level facade used by the agent application service. Provides
 * end-to-end flows:
 *   - createDocumentArtifact / createImageArtifact (with initial revision)
 *   - applyDocumentProposal (validate → conflict check → apply → revision)
 *   - run image canvas operations → save revision
 *   - export an artifact revision
 *
 * Keeps the "AI never overwrites canonical content directly" invariant:
 * canonical mutations only happen through apply* methods after user approval.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/04 §9; GUI_Plan/07; GUI_Plan/08 §7; GUI_Plan/09 §8
 */

import type { CoworkStore } from "../storage/CoworkStore.js";
import { CoworkArtifactRepository, RevisionConflictError } from "../storage/CoworkArtifactRepository.js";
import { CoworkTaskService } from "./CoworkTaskService.js";
import {
  validateProposalAgainstDoc,
  applyProposalToDoc,
  buildConflictResult,
  ProposalValidationError,
} from "./DocumentProposalService.js";
import { ImageCanvasService } from "./ImageCanvasService.js";
import { CoworkProposalService } from "./CoworkProposalService.js";
import { CoworkExportService, type ExportRenderer } from "./CoworkExportService.js";
import type { CoworkDocumentV1, DocumentProposalV1 } from "../contracts/document.js";
import type { ImageCanvasDocumentV1 } from "../contracts/image.js";
import type { ApplyResult } from "../contracts/project.js";
import type { CoworkRevision, ExportFormat, OverwritePolicy } from "../contracts/assets.js";
import type { JsonValue } from "../contracts/common.js";

export interface ApplyDocumentProposalInput {
  projectId: string;
  artifactId: string;
  proposal: DocumentProposalV1;
  selectedOpIds?: string[];
  expectedHeadRevisionId: string;
  runId?: string;
}

export interface SaveCanvasInput {
  projectId: string;
  artifactId: string;
  canvas: ImageCanvasDocumentV1;
  expectedHeadRevisionId?: string;
  summary?: string;
  runId?: string;
}

export interface ExportArtifactInput {
  projectId: string;
  artifactId: string;
  revisionId: string;
  format: ExportFormat;
  destinationPath: string;
  options?: Record<string, JsonValue>;
  overwritePolicy?: OverwritePolicy;
  requestedByTaskId?: string;
}

export class CoworkOrchestrator {
  readonly tasks: CoworkTaskService;
  readonly canvas: ImageCanvasService;
  readonly exportService: CoworkExportService;

  constructor(
    private readonly store: CoworkStore,
    private readonly projectRoot: string,
    maxConcurrentRuns = 3,
  ) {
    this.tasks = new CoworkTaskService(store.tasks(projectRoot), maxConcurrentRuns);
    this.canvas = new ImageCanvasService();
    this.exportService = new CoworkExportService();
  }

  private artifacts(): CoworkArtifactRepository {
    return this.store.artifacts(this.projectRoot);
  }

  private proposals(): CoworkProposalService {
    return new CoworkProposalService(this.projectRoot);
  }

  registerExportRenderer(renderer: ExportRenderer): void {
    this.exportService.registerRenderer(renderer);
  }

  /** Create a document artifact with an initial manual-save revision. */
  async createDocumentArtifact(input: {
    projectId: string;
    name: string;
    createdByTaskId: string;
    initialDoc: CoworkDocumentV1;
  }): Promise<{ artifactId: string; revisionId: string }> {
    const repo = this.artifacts();
    const manifest = await repo.create({
      projectId: input.projectId,
      kind: "document",
      name: input.name,
      createdByTaskId: input.createdByTaskId,
      exportProfiles: [{ format: "md" }, { format: "html" }, { format: "pdf" }],
    });
    const revision = await repo.saveRevision({
      projectId: input.projectId,
      artifactId: manifest.artifactId,
      kind: "manual-save",
      actor: "user",
      content: input.initialDoc as unknown as JsonValue,
      referencedAssetIds: [],
      summary: "Initial document",
    });
    await this.tasks.linkArtifact(input.createdByTaskId, manifest.artifactId);
    return { artifactId: manifest.artifactId, revisionId: revision.revisionId };
  }

  /** Create an image artifact with an initial canvas revision. */
  async createImageArtifact(input: {
    projectId: string;
    name: string;
    createdByTaskId: string;
    initialCanvas: ImageCanvasDocumentV1;
  }): Promise<{ artifactId: string; revisionId: string }> {
    const repo = this.artifacts();
    const manifest = await repo.create({
      projectId: input.projectId,
      kind: "image",
      name: input.name,
      createdByTaskId: input.createdByTaskId,
      exportProfiles: [{ format: "png" }, { format: "jpeg" }, { format: "webp" }],
    });
    const revision = await repo.saveRevision({
      projectId: input.projectId,
      artifactId: manifest.artifactId,
      kind: "manual-save",
      actor: "user",
      content: input.initialCanvas as unknown as JsonValue,
      referencedAssetIds: this.canvas.referencedAssetIds(input.initialCanvas),
      summary: "Initial canvas",
    });
    await this.tasks.linkArtifact(input.createdByTaskId, manifest.artifactId);
    return { artifactId: manifest.artifactId, revisionId: revision.revisionId };
  }

  /**
   * Validate and apply a document proposal, producing a new ai-apply revision.
   * Enforces base==HEAD (conflict otherwise) and never auto-applies.
   */
  async applyDocumentProposal(input: ApplyDocumentProposalInput): Promise<ApplyResult> {
    const repo = this.artifacts();
    const manifest = await repo.get(input.artifactId);

    // Conflict check: base revision must equal current HEAD.
    if (input.proposal.baseRevisionId !== manifest.headRevisionId) {
      return buildConflictResult(
        input.proposal.baseRevisionId,
        manifest.headRevisionId ?? "none",
        [],
      );
    }

    // Read the current canonical document.
    const doc = (await repo.readRevisionContent(input.artifactId)) as unknown as CoworkDocumentV1;

    // Validate proposal against the doc.
    const validation = validateProposalAgainstDoc(doc, input.proposal);
    if (!validation.ok) {
      throw new ProposalValidationError(
        "INVALID_PROPOSAL",
        `Proposal validation failed: ${validation.errors.join("; ")}`,
      );
    }

    // Apply (pure) → new doc.
    const { doc: newDoc, appliedOpIds, skippedOpIds } = applyProposalToDoc(
      doc,
      input.proposal,
      input.selectedOpIds,
    );

    // Persist as a new ai-apply revision (optimistic concurrency on HEAD).
    let revision: CoworkRevision;
    try {
      revision = await repo.saveRevision({
        projectId: input.projectId,
        artifactId: input.artifactId,
        kind: "ai-apply",
        actor: "assistant",
        content: newDoc as unknown as JsonValue,
        referencedAssetIds: collectDocAssetIds(newDoc),
        summary: input.proposal.summary,
        runId: input.runId,
        expectedHeadRevisionId: input.expectedHeadRevisionId,
      });
    } catch (err) {
      if (err instanceof RevisionConflictError) {
        return buildConflictResult(
          input.expectedHeadRevisionId,
          err.actualHead ?? "unknown",
          [],
        );
      }
      throw err;
    }

    return {
      ok: true,
      newRevisionId: revision.revisionId,
      appliedOpIds,
      skippedOpIds,
    };
  }

  /** Save a (user- or AI-edited) canvas as a new revision. */
  async saveCanvas(input: SaveCanvasInput): Promise<CoworkRevision> {
    const repo = this.artifacts();
    return repo.saveRevision({
      projectId: input.projectId,
      artifactId: input.artifactId,
      kind: input.runId ? "ai-apply" : "manual-save",
      actor: input.runId ? "assistant" : "user",
      content: input.canvas as unknown as JsonValue,
      referencedAssetIds: this.canvas.referencedAssetIds(input.canvas),
      summary: input.summary,
      runId: input.runId,
      expectedHeadRevisionId: input.expectedHeadRevisionId,
    });
  }

  /** Start an export job for a specific revision. */
  async exportArtifact(input: ExportArtifactInput): Promise<{
    jobId: string;
    promise: Promise<import("../contracts/assets.js").ExportJobResult>;
  }> {
    const repo = this.artifacts();
    const assetStore = this.store.assets(this.projectRoot);
    return this.exportService.startExport(
      {
        projectId: input.projectId,
        artifactId: input.artifactId,
        revisionId: input.revisionId,
        requestedByTaskId: input.requestedByTaskId,
        format: input.format,
        destinationPath: input.destinationPath,
        options: input.options,
        overwritePolicy: input.overwritePolicy,
      },
      {
        readRevisionContent: (artifactId, revisionId) =>
          repo.readRevisionContent(artifactId, revisionId),
        resolveAsset: async (assetId) => {
          const asset = await assetStore.get(assetId);
          return assetStore.readBytes(asset);
        },
      },
    );
  }
}

/** Collect asset ids referenced by image nodes in a document. */
function collectDocAssetIds(doc: CoworkDocumentV1): string[] {
  const ids = new Set<string>();
  const walk = (nodes: CoworkDocumentV1["doc"]["content"]) => {
    for (const node of nodes) {
      if (node.type === "image") ids.add(node.assetId);
      if (node.type === "blockquote" || node.type === "callout") walk(node.content);
      if (node.type === "bulletList" || node.type === "orderedList") {
        for (const item of node.content) walk(item.content);
      }
      if (node.type === "table") {
        for (const row of node.content) {
          for (const cell of row.content) walk(cell.content);
        }
      }
    }
  };
  walk(doc.doc.content);
  return [...ids];
}
