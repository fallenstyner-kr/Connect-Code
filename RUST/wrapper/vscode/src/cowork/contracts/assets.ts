/**
 * Cowork Domain Contracts — Asset, Revision, Export, Job
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07-cowork-domain-and-storage-plan.md §5, §6, §12
 */

import type { JsonValue } from "./common.js";

// ─── Asset ───

export type AssetSource = "import" | "generated" | "derived" | "clipboard";

export interface AssetProvenance {
  operation: "generate" | "edit" | "variation" | "remove-background" | "manual-export";
  providerId?: string;
  model?: string;
  promptHash?: string;
  /**
   * Verbatim prompt, recorded only when the user opts in via the
   * `logPromptContent` setting. Off by default: the hash is enough to prove two
   * assets came from the same prompt without persisting what was typed.
   */
  prompt?: string;
  sourceAssetHashes?: string[];
  maskHash?: string;
  createdAt: string;
  runId?: string;
}

export interface CoworkAsset {
  assetId: string;
  mediaType: string;
  originalName: string;
  relativePath: string;
  byteLength: number;
  sha256: string;
  width?: number;
  height?: number;
  createdAt: string;
  source: AssetSource;
  parentAssetIds?: string[];
  provenance?: AssetProvenance;
}

/** Hard ceilings for asset ingress (09 §4). Exact values fixed by spike. */
export interface AssetLimits {
  maxSingleBytes: number;
  maxDecodedDimension: number;
  maxTotalPixels: number;
  maxAssetsPerProject: number;
  maxTotalBytesPerProject: number;
  maxCanvasDimension: number;
  base64IpcForbiddenBytes: number;
}

export const DEFAULT_ASSET_LIMITS: AssetLimits = {
  maxSingleBytes: 100 * 1024 * 1024, // 100 MB
  maxDecodedDimension: 16384,
  /**
   * 100 megapixels — deliberately *not* `maxDecodedDimension²`.
   *
   * It used to be exactly 16384², which meant the edge check always tripped
   * first and this ceiling could never be the one that rejected an image: a
   * 16000 × 16000 bomb (256 MP, ~1 GB decoded) passed both. Keeping the two
   * independent is what makes this limit do anything at all.
   */
  maxTotalPixels: 100_000_000,
  maxAssetsPerProject: 5000,
  maxTotalBytesPerProject: 5 * 1024 * 1024 * 1024, // 5 GB
  maxCanvasDimension: 8192,
  base64IpcForbiddenBytes: 8 * 1024 * 1024, // 8 MB
};

// ─── Revision ───

export type RevisionKind =
  | "manual-save"
  | "ai-proposal"
  | "ai-apply"
  | "import"
  | "recovery";

export type RevisionActor = "user" | "assistant" | "system";

export interface CoworkRevision {
  revisionId: string;
  projectId: string;
  artifactId: string;
  parentRevisionId?: string;
  kind: RevisionKind;
  createdAt: string;
  actor: RevisionActor;
  contentHash: string;
  snapshotPath: string;
  referencedAssetIds: string[];
  summary?: string;
  runId?: string;
}

export interface SaveArtifactRevisionInput {
  projectId: string;
  artifactId: string;
  kind: RevisionKind;
  actor: RevisionActor;
  content: JsonValue;
  referencedAssetIds: string[];
  summary?: string;
  runId?: string;
  /** Optimistic concurrency: must equal current HEAD (or undefined for first). */
  expectedHeadRevisionId?: string;
}

// ─── Proposal ───

export interface CoworkProposalRecord {
  proposalId: string;
  projectId: string;
  artifactId: string;
  taskId: string;
  kind: "document" | "image";
  status: "created" | "previewing" | "applying" | "applied" | "rejected" | "conflict";
  baseRevisionId: string;
  proposalRevisionId: string;
  summary: string;
  createdAt: string;
  updatedAt: string;
  runId?: string;
}

// ─── Export Job ───

/**
 * Office formats are rendered by the managed local MCP sidecars.  Keeping
 * them in the domain union makes the renderer, IPC contract and job status
 * use the same vocabulary while the actual bytes still stay behind the
 * agent/main boundary.
 */
export type ExportFormat = "md" | "html" | "pdf" | "docx" | "png" | "jpeg" | "webp" | "pptx" | "xlsx";
export type OverwritePolicy = "fail" | "confirm" | "versioned";

export interface ExportJob {
  jobId: string;
  projectId: string;
  artifactId: string;
  revisionId: string;
  requestedByTaskId?: string;
  format: ExportFormat;
  destinationHandleId: string;
  options: Record<string, JsonValue>;
  overwritePolicy: OverwritePolicy;
}

export type ExportJobStatus =
  | "queued"
  | "running"
  | "cancel-requested"
  | "completed"
  | "failed"
  | "cancelled";

export interface ExportJobResult {
  jobId: string;
  status: ExportJobStatus;
  outputPath?: string;
  byteLength?: number;
  sha256?: string;
  format?: ExportFormat;
  revisionId?: string;
  errorCode?: string;
  errorMessage?: string;
}

// ─── Image Job ───

export type ImageOperation =
  | "generate"
  | "edit"
  | "variation"
  | "remove-background"
  | "upscale";

export type ImageJobStatus =
  | "queued"
  | "running"
  | "cancel-requested"
  | "completed"
  | "failed"
  | "cancelled";

export interface ImageJob {
  jobId: string;
  projectId: string;
  taskId: string;
  artifactId?: string;
  baseRevisionId?: string;
  operation: ImageOperation;
  status: ImageJobStatus;
  progress?: number;
  stage?: string;
  resultAssetIds?: string[];
  errorCode?: string;
  errorMessage?: string;
  createdAt: string;
  updatedAt: string;
}
