import { createHash, randomUUID } from "node:crypto";

export interface ExternalTransferRequestV1 {
  schemaVersion: 1;
  transferId: string;
  runId: string;
  workspaceId: string;
  projectId?: string;
  taskId?: string;
  capabilityId: string;
  destination: { class: "provider" | "mcp" | "web-origin" | "device"; displayLabel: string; origin?: string; remote: true };
  payloadSummary: { textChars: number; documentCount: number; imageCount: number; fileCount: number; estimatedBytes: number; categories: string[] };
  redaction: { scanned: boolean; categoriesFound: string[]; blocked: boolean; sanitizedDigest: string };
  targetDigest: string;
  expiresAt: string;
}

export type TransferState = "created" | "scanning" | "blocked" | "awaiting-approval" | "approved" | "dispatching" | "completed" | "denied" | "expired" | "cancelled" | "dispatch-failed";

interface PendingTransfer { request: ExternalTransferRequestV1; state: TransferState; runId: string; }

const SECRET_PATTERNS: readonly [string, RegExp][] = [
  ["api-key", /(?:api[_ -]?key|authorization|bearer)\s*[:=]\s*[^\s]+/i],
  ["private-key", /-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----/i],
  ["password", /(?:password|passwd|pwd)\s*[:=]\s*[^\s]+/i],
  ["env-secret", /(?:^|[\/\\])\.env(?:[.\/\\]|$)/i],
];
const PII_PATTERNS: readonly [string, RegExp][] = [
  ["email", /\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b/i],
  ["phone", /\b(?:\+?\d[\d ()-]{7,}\d)\b/],
];

export class ExternalTransferGate {
  private readonly pending = new Map<string, PendingTransfer>();
  constructor(private readonly ttlMs = 5 * 60 * 1000) {}

  create(input: Omit<ExternalTransferRequestV1, "schemaVersion" | "transferId" | "redaction" | "targetDigest" | "expiresAt">, payload: unknown): ExternalTransferRequestV1 {
    const categoriesFound = scanSensitive(payload);
    const blocked = categoriesFound.some((category) => ["api-key", "private-key", "password", "env-secret"].includes(category));
    const sanitizedDigest = digest({ capabilityId: input.capabilityId, destination: input.destination, payload: redact(payload) });
    const request: ExternalTransferRequestV1 = {
      ...input, schemaVersion: 1, transferId: `transfer_${randomUUID()}`,
      redaction: { scanned: true, categoriesFound, blocked, sanitizedDigest },
      targetDigest: digest({ destination: input.destination, payload: redact(payload) }),
      expiresAt: new Date(Date.now() + this.ttlMs).toISOString(),
    };
    const state: TransferState = blocked ? "blocked" : "awaiting-approval";
    this.pending.set(request.transferId, { request, state, runId: request.runId });
    return request;
  }

  approve(transferId: string, targetDigest: string): ExternalTransferRequestV1 {
    const entry = this.require(transferId);
    // A hard-denied transfer used to surface as TRANSFER_DIGEST_MISMATCH, which
    // reads as "try again with a fresh preview" — the one thing that will never
    // work, because the payload contains a credential. §20 gives it its own
    // code so the UI can say to remove the secret instead.
    if (entry.state === "blocked") throw new Error("TRANSFER_SECRET_BLOCKED");
    if (entry.state === "expired") throw new Error("TRANSFER_APPROVAL_EXPIRED");
    if (entry.state !== "awaiting-approval") throw new Error("TRANSFER_NOT_PENDING");
    if (entry.request.targetDigest !== targetDigest) throw new Error("TRANSFER_DIGEST_MISMATCH");
    entry.state = "approved";
    return entry.request;
  }

  consume(transferId: string, targetDigest: string): ExternalTransferRequestV1 {
    const entry = this.require(transferId);
    if (entry.state !== "approved" || entry.request.targetDigest !== targetDigest) throw new Error("TRANSFER_NOT_APPROVED");
    entry.state = "dispatching";
    return entry.request;
  }

  complete(transferId: string, ok: boolean): void {
    const entry = this.require(transferId);
    if (entry.state !== "dispatching") throw new Error("TRANSFER_NOT_DISPATCHING");
    entry.state = ok ? "completed" : "dispatch-failed";
  }

  cancelRun(runId: string): void {
    for (const entry of this.pending.values()) if (entry.runId === runId && ["awaiting-approval", "approved"].includes(entry.state)) entry.state = "cancelled";
  }

  state(transferId: string): TransferState { return this.require(transferId).state; }

  private require(id: string): PendingTransfer {
    const entry = this.pending.get(id);
    if (!entry) throw new Error("TRANSFER_NOT_FOUND");
    if (Date.parse(entry.request.expiresAt) <= Date.now() && ["awaiting-approval", "approved"].includes(entry.state)) { entry.state = "expired"; }
    return entry;
  }
}

export function scanSensitive(value: unknown): string[] {
  const text = typeof value === "string" ? value : JSON.stringify(value ?? "");
  const found = new Set<string>();
  for (const [category, pattern] of [...SECRET_PATTERNS, ...PII_PATTERNS]) if (pattern.test(text)) found.add(category);
  return [...found].sort();
}

function redact(value: unknown): unknown {
  // The group was non-capturing, so `$1` was emitted literally and every
  // redacted secret collapsed to the same "$1:[REDACTED]" string. The secret
  // was still removed, but two different credentials produced an identical
  // sanitized digest — and the digest is what binds an approval to a payload.
  if (typeof value === "string") return value.replace(/(api[_ -]?key|authorization|bearer|password|passwd|pwd)(\s*[:=]\s*)[^\s]+/gi, "$1$2[REDACTED]");
  if (Array.isArray(value)) return value.map(redact);
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, /key|token|secret|password/i.test(key) ? "[REDACTED]" : redact(item)]),
    );
  }
  return value;
}

function digest(value: unknown): string { return createHash("sha256").update(JSON.stringify(value)).digest("hex"); }
