/**
 * Cowork Storage — schema validators
 *
 * Runtime validation of persisted Cowork manifests/content. Forward-compatible:
 * unknown fields are preserved, invalid required fields throw ValidationError.
 * No external validator dependency to keep the core host-neutral.
 * Reference: GUI_Plan/07 §4, §5, §6; GUI_Plan/08 §3; GUI_Plan/09 §3
 */

import type {
  CoworkProjectManifestV1,
  CoworkTaskManifestV1,
  CoworkArtifactManifestV1,
  CoworkRunManifestV1,
} from "../contracts/project.js";
import type { CoworkAsset, CoworkRevision } from "../contracts/assets.js";
import type { CoworkDocumentV1, BlockNode } from "../contracts/document.js";
import type { ImageCanvasDocumentV1 } from "../contracts/image.js";
import { PathSafetyError, sanitizeCoworkId, sanitizeRelativePath } from "./pathSafety.js";

export class ValidationError extends Error {
  constructor(
    public readonly code: string,
    message: string,
    public readonly field?: string,
  ) {
    super(message);
    this.name = "ValidationError";
  }
}

function assertObject(value: unknown, field: string): asserts value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new ValidationError("NOT_OBJECT", `${field} must be an object`, field);
  }
}

function assertString(value: unknown, field: string): asserts value is string {
  if (typeof value !== "string" || value.length === 0) {
    throw new ValidationError("NOT_STRING", `${field} must be a non-empty string`, field);
  }
}

function assertNumber(value: unknown, field: string): asserts value is number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new ValidationError("NOT_NUMBER", `${field} must be a finite number`, field);
  }
}

function assertSchemaVersion(value: unknown, expected: number, field: string): void {
  if (value !== expected) {
    throw new ValidationError(
      "SCHEMA_VERSION",
      `${field} schemaVersion must be ${expected}, got ${String(value)}`,
      field,
    );
  }
}

// ─── Project ───

export function validateProjectManifest(input: unknown): CoworkProjectManifestV1 {
  assertObject(input, "manifest");
  assertSchemaVersion(input.schemaVersion, 1, "manifest");
  assertString(input.projectId, "projectId");
  assertString(input.name, "name");
  assertString(input.createdAt, "createdAt");
  assertString(input.updatedAt, "updatedAt");
  if (!Array.isArray(input.connectedFolders)) {
    throw new ValidationError("NOT_ARRAY", "connectedFolders must be an array", "connectedFolders");
  }
  if (typeof input.projectMemoryEnabled !== "boolean") {
    throw new ValidationError(
      "NOT_BOOLEAN",
      "projectMemoryEnabled must be boolean",
      "projectMemoryEnabled",
    );
  }
  // Preserve unknown fields by returning the object as-is (typed).
  return input as unknown as CoworkProjectManifestV1;
}

// ─── Task ───

const TASK_STATUSES = new Set([
  "draft", "planning", "queued", "running", "waiting",
  "paused", "completed", "failed", "cancelled",
]);

export function validateTaskManifest(input: unknown): CoworkTaskManifestV1 {
  assertObject(input, "task");
  assertSchemaVersion(input.schemaVersion, 1, "task");
  assertString(input.taskId, "taskId");
  assertString(input.projectId, "projectId");
  assertString(input.title, "title");
  if (!TASK_STATUSES.has(input.status as string)) {
    throw new ValidationError("BAD_STATUS", `Invalid task status: ${String(input.status)}`, "status");
  }
  if (!Array.isArray(input.runIds)) {
    throw new ValidationError("NOT_ARRAY", "runIds must be an array", "runIds");
  }
  if (!Array.isArray(input.artifactIds)) {
    throw new ValidationError("NOT_ARRAY", "artifactIds must be an array", "artifactIds");
  }
  assertNumber(input.version, "version");
  return input as unknown as CoworkTaskManifestV1;
}

// ─── Artifact ───

const ARTIFACT_KINDS = new Set(["document", "image", "fileset"]);

export function validateArtifactManifest(input: unknown): CoworkArtifactManifestV1 {
  assertObject(input, "artifact");
  assertSchemaVersion(input.schemaVersion, 1, "artifact");
  assertString(input.artifactId, "artifactId");
  assertString(input.projectId, "projectId");
  try {
    sanitizeCoworkId(input.artifactId, "artifactId");
    sanitizeCoworkId(input.projectId, "projectId");
  } catch (error) {
    throw new ValidationError("UNSAFE_ID", error instanceof Error ? error.message : "Invalid artifact identifier");
  }
  if (!ARTIFACT_KINDS.has(input.kind as string)) {
    throw new ValidationError("BAD_KIND", `Invalid artifact kind: ${String(input.kind)}`, "kind");
  }
  assertString(input.name, "name");
  const expectedEntrypoint = input.kind === "document"
    ? "content/document.json"
    : input.kind === "image" ? "content/canvas.json" : "content/fileset.json";
  if (input.canonicalEntrypoint !== undefined && input.canonicalEntrypoint !== expectedEntrypoint) {
    throw new ValidationError("UNSAFE_PATH", "canonicalEntrypoint is not valid for the artifact kind", "canonicalEntrypoint");
  }
  if (input.revisionDirectory !== undefined && input.revisionDirectory !== "revisions") {
    throw new ValidationError("UNSAFE_PATH", "revisionDirectory must be 'revisions'", "revisionDirectory");
  }
  if (input.referencedAssetIds !== undefined && (!Array.isArray(input.referencedAssetIds) || input.referencedAssetIds.some((id) => {
    try { sanitizeCoworkId(id, "assetId"); return false; } catch { return true; }
  }))) {
    throw new ValidationError("UNSAFE_ID", "referencedAssetIds contains an invalid identifier", "referencedAssetIds");
  }
  for (const [field, value] of [["createdByTaskId", input.createdByTaskId], ["lastModifiedByTaskId", input.lastModifiedByTaskId]] as const) {
    if (value === undefined) continue;
    assertString(value, field);
    try { sanitizeCoworkId(value, field); } catch (error) {
      throw new ValidationError("UNSAFE_ID", error instanceof Error ? error.message : `Invalid ${field}`, field);
    }
  }
  if (input.headRevisionId !== undefined) {
    assertString(input.headRevisionId, "headRevisionId");
    try { sanitizeCoworkId(input.headRevisionId, "headRevisionId"); } catch (error) {
      throw new ValidationError("UNSAFE_ID", error instanceof Error ? error.message : "Invalid headRevisionId", "headRevisionId");
    }
  }
  return input as unknown as CoworkArtifactManifestV1;
}

// ─── Run ───

const RUN_STATUSES = new Set(["pending", "running", "completed", "failed", "cancelled"]);

export function validateRunManifest(input: unknown): CoworkRunManifestV1 {
  assertObject(input, "run");
  assertSchemaVersion(input.schemaVersion, 1, "run");
  assertString(input.runId, "runId");
  assertString(input.taskId, "taskId");
  if (!RUN_STATUSES.has(input.status as string)) {
    throw new ValidationError("BAD_STATUS", `Invalid run status: ${String(input.status)}`, "status");
  }
  return input as unknown as CoworkRunManifestV1;
}

// ─── Asset ───

export function validateAsset(input: unknown): CoworkAsset {
  assertObject(input, "asset");
  assertString(input.assetId, "assetId");
  assertString(input.mediaType, "mediaType");
  assertString(input.relativePath, "relativePath");
  assertString(input.sha256, "sha256");
  assertNumber(input.byteLength, "byteLength");
  if (input.byteLength < 0) {
    throw new ValidationError("NEGATIVE", "byteLength must be >= 0", "byteLength");
  }
  let safeRelativePath: string;
  try {
    safeRelativePath = sanitizeRelativePath(input.relativePath);
  } catch (error) {
    const message = error instanceof PathSafetyError ? error.message : "Invalid relative asset path";
    throw new ValidationError("UNSAFE_PATH", message, "relativePath");
  }
  // Asset paths are persisted data that may be reopened long after import.
  // Keep the namespace closed so a modified index cannot redirect a later
  // provider upload, preview, or export to an arbitrary workspace file.
  const [bucket, ...rest] = safeRelativePath.split("/");
  if (safeRelativePath !== input.relativePath
      || !["original", "derived", "thumbnails"].includes(bucket ?? "")
      || rest.length === 0) {
    throw new ValidationError("UNSAFE_PATH", "Asset path must be a canonical path below an asset bucket", "relativePath");
  }
  return input as unknown as CoworkAsset;
}

// ─── Revision ───

const REVISION_KINDS = new Set([
  "manual-save", "ai-proposal", "ai-apply", "import", "recovery",
]);

export function validateRevision(input: unknown): CoworkRevision {
  assertObject(input, "revision");
  assertString(input.revisionId, "revisionId");
  assertString(input.artifactId, "artifactId");
  if (!REVISION_KINDS.has(input.kind as string)) {
    throw new ValidationError("BAD_KIND", `Invalid revision kind: ${String(input.kind)}`, "kind");
  }
  assertString(input.contentHash, "contentHash");
  assertString(input.snapshotPath, "snapshotPath");
  return input as unknown as CoworkRevision;
}

// ─── Document AST ───

const BLOCK_NODE_TYPES = new Set([
  "paragraph", "heading", "bulletList", "orderedList", "blockquote",
  "codeBlock", "horizontalRule", "table", "image", "callout", "pageBreak", "opaque",
]);

function validateBlockNode(node: unknown, path: string): BlockNode {
  assertObject(node, path);
  const type = node.type;
  if (typeof type !== "string" || !BLOCK_NODE_TYPES.has(type)) {
    // Preserve unknown node types as opaque rather than dropping them.
    return {
      type: "opaque",
      nodeId: typeof node.nodeId === "string" ? node.nodeId : "unknown",
      originalType: String(type),
      raw: node as never,
    };
  }
  if (typeof node.nodeId !== "string" || node.nodeId.length === 0) {
    throw new ValidationError("NO_NODE_ID", `${path} must have a nodeId`, `${path}.nodeId`);
  }
  return node as unknown as BlockNode;
}

export function validateDocument(input: unknown): CoworkDocumentV1 {
  assertObject(input, "document");
  assertSchemaVersion(input.schemaVersion, 1, "document");
  assertObject(input.doc, "document.doc");
  if (input.doc.type !== "doc") {
    throw new ValidationError("BAD_DOC", "document.doc.type must be 'doc'", "document.doc.type");
  }
  if (!Array.isArray(input.doc.content)) {
    throw new ValidationError("NOT_ARRAY", "document.doc.content must be an array", "document.doc.content");
  }
  const content = (input.doc.content as unknown[]).map((n, i) =>
    validateBlockNode(n, `document.doc.content[${i}]`),
  );
  return {
    schemaVersion: 1,
    doc: { type: "doc", content },
    metadata: input.metadata as CoworkDocumentV1["metadata"],
  };
}

// ─── Image canvas ───

const CANVAS_OBJECT_TYPES = new Set(["raster", "text", "shape", "group"]);

export function validateImageCanvas(input: unknown): ImageCanvasDocumentV1 {
  assertObject(input, "canvas");
  assertSchemaVersion(input.schemaVersion, 1, "canvas");
  assertObject(input.canvas, "canvas.canvas");
  assertNumber(input.canvas.width, "canvas.width");
  assertNumber(input.canvas.height, "canvas.height");
  if (input.canvas.width <= 0 || input.canvas.height <= 0) {
    throw new ValidationError("BAD_DIMENSION", "canvas dimensions must be > 0", "canvas");
  }
  if (!Array.isArray(input.objects)) {
    throw new ValidationError("NOT_ARRAY", "canvas.objects must be an array", "objects");
  }
  for (const obj of input.objects as unknown[]) {
    assertObject(obj, "canvas.objects[]");
    if (typeof obj.type !== "string" || !CANVAS_OBJECT_TYPES.has(obj.type)) {
      throw new ValidationError("BAD_OBJECT", `Invalid canvas object type: ${String(obj.type)}`, "objects");
    }
    if (typeof obj.objectId !== "string" || obj.objectId.length === 0) {
      throw new ValidationError("NO_OBJECT_ID", "canvas object must have objectId", "objects");
    }
  }
  if (!Array.isArray(input.objectOrder)) {
    throw new ValidationError("NOT_ARRAY", "canvas.objectOrder must be an array", "objectOrder");
  }
  return input as unknown as ImageCanvasDocumentV1;
}
