import { createHash } from "node:crypto";

/**
 * One audit record shape for every tool call — native, MCP, browser or
 * delegated (GUI_Plan 39 P1-05, §11.3).
 *
 * The audit wrapper used to live at the Cowork domain-tool assembly point, so
 * anything that did not go through it — an MCP bridge call, a sub-agent — left
 * no trace. Moving the record to a single shape is only half the fix; the other
 * half is that the record makes it *impossible* to write the wrong thing.
 *
 * That is why this module takes digests rather than values. A function that
 * accepted a `target: string` and promised to redact it would be one careless
 * caller away from a prompt in the log; `targetDigest` has nothing to redact.
 * `assertNoRawContent` is the backstop for the fields that must stay free-form.
 */

export type AuditOutcome = "ok" | "denied" | "failed" | "cancelled" | "timeout";

export interface CapabilityAuditRecordV1 {
  schemaVersion: 1;
  recordedAt: string;
  runId: string;
  workspaceId: string;
  taskId?: string;
  planId?: string;
  stepId?: string;
  routeId?: string;
  capabilityId: string;
  manifestVersion: number;
  toolName: string;
  adapter: string;
  executionZone: string;
  /** MCP only: which operation the classifier resolved. */
  operation?: string;
  /** SHA-256 over the canonical target, never the target itself. */
  targetDigest?: string;
  resultDigest?: string;
  approvalId?: string;
  transferId?: string;
  attempt: number;
  durationMs: number;
  bytesOut?: number;
  bytesIn?: number;
  outcome: AuditOutcome;
  errorCode?: string;
  cancellation?: "acknowledged" | "incomplete" | "not-requested";
}

export type CapabilityAuditSink = (record: CapabilityAuditRecordV1) => void;

/** Hashes a target so the record can prove two calls hit the same thing without naming it. */
export function auditDigest(value: unknown): string {
  return createHash("sha256").update(typeof value === "string" ? value : JSON.stringify(value ?? null)).digest("hex");
}

/**
 * Patterns that must never appear in an audit record (§11.3 "기록 금지").
 *
 * These are shapes, not an exhaustive filter — the record is built from digests
 * and enum values precisely because a pattern list cannot be exhaustive. This
 * catches the mistake of a new field being wired straight to a raw value.
 */
const FORBIDDEN: readonly [string, RegExp][] = [
  ["absolute-windows-path", /\b[A-Za-z]:[\\/]/],
  ["unc-path", /\\\\[^\s\\]+\\/],
  ["absolute-unix-path", /(?:^|["\s])\/(?:home|Users|root|var|etc|opt)\//],
  ["authorization-header", /\bauthorization\s*[:=]/i],
  ["bearer-token", /\bbearer\s+[A-Za-z0-9._-]{10,}/i],
  ["api-key", /\b(?:api[-_]?key|access[-_]?token|client[-_]?secret)\b\s*[:=]/i],
  ["private-key", /-----BEGIN [A-Z ]*PRIVATE KEY-----/],
  ["cookie", /\bset-cookie\s*[:=]/i],
  ["email", /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/],
];

export interface ForbiddenContentFinding {
  field: string;
  category: string;
}

/**
 * Scans a finished record for content the retention policy forbids.
 *
 * Digest fields are skipped: a 64-character hex string cannot match these
 * patterns, and scanning it would only slow the write path down.
 */
export function findForbiddenContent(record: CapabilityAuditRecordV1): ForbiddenContentFinding[] {
  const findings: ForbiddenContentFinding[] = [];
  for (const [field, value] of Object.entries(record)) {
    if (typeof value !== "string") continue;
    if (field.endsWith("Digest")) continue;
    for (const [category, pattern] of FORBIDDEN) {
      if (pattern.test(value)) findings.push({ field, category });
    }
  }
  return findings;
}

export class CapabilityAuditError extends Error {
  constructor(readonly findings: ForbiddenContentFinding[]) {
    // Report which field and which category — never the matched text, which is
    // the very thing that must not be written down.
    super(`AUDIT_FORBIDDEN_CONTENT:${findings.map((f) => `${f.field}/${f.category}`).join(",")}`);
    this.name = "CapabilityAuditError";
  }
}

/**
 * Writes a record after checking it.
 *
 * Throwing on a violation is deliberate. Dropping the record instead would make
 * a leak look like a gap in the log, and the run would continue as if the call
 * had been audited.
 */
export function writeAuditRecord(sink: CapabilityAuditSink, record: CapabilityAuditRecordV1): void {
  const findings = findForbiddenContent(record);
  if (findings.length > 0) throw new CapabilityAuditError(findings);
  sink(record);
}
