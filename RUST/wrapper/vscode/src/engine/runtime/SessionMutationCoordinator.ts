import { readFile } from "node:fs/promises";
import type { ChatMessage } from "../../providers/types.js";
import { lockedMutateJsonWithFallback, parseJsonStrippingBom, volatileFallbackFor } from "./AtomicFile.js";
import type { SessionRecord, SessionSummary } from "./Session.js";

/**
 * Plan 121 §3.1: the fields a compaction commit is allowed to own. Every other field on
 * `SessionRecord` (events, goal/plan/multi-edit IDs, lease, ...) is preserved untouched by
 * re-reading the current on-disk record inside the same file lock instead of persisting a
 * caller-held full-record clone.
 */
export interface SessionMutationPatch {
  messages?: ChatMessage[];
  summaries?: SessionSummary[];
  compactedFrom?: string[];
  /** Clear `lastFailureKind` (RC-13) as part of this commit. */
  clearFailure?: boolean;
}

export type CommitPatchResult =
  | { outcome: "committed"; record: SessionRecord }
  | { outcome: "conflict"; current: SessionRecord };

async function readSessionRecord(filePath: string): Promise<SessionRecord> {
  const raw = await readFile(filePath, "utf8");
  return parseJsonStrippingBom(raw) as SessionRecord;
}

/**
 * 권한 오류 폴백 (1.8.0 S3a, F2) — 이 세션 파일의 휘발성 자리(`AtomicFile.volatileFallbackFor`: 데이터 루트 아래면 같은 상대 위치).
 * 예전에는 어느 세션이든 `<cwd>/.connect-code/sessions/latest.json` 하나였다 — 작업공간에 쓰고, 다른 세션과 한 파일을 나눠 썼다.
 * `Session.save` 의 폴백과 같은 자리라 같은 대화가 두 곳으로 갈라지지 않는다.
 */
function fallbackSessionPath(primary: string): string {
  return volatileFallbackFor(primary, "sessions");
}

/**
 * Plan 121 §3.1 (RC-18): commit a compaction patch under expected-revision CAS. Re-reads the
 * current on-disk record inside the existing atomic file lock, rejects if `revision` has moved
 * since the caller started compacting (someone else saved in the meantime), and otherwise
 * applies only the patch-owned fields — every other field on the current record (events,
 * goal/plan/multi-edit ids, activeRunLease, ...) survives untouched. On conflict the file is
 * rewritten with its own unchanged content (a harmless no-op write) so the on-disk record stays
 * byte-for-byte what it was.
 */
export async function commitSessionPatch(
  filePath: string,
  expectedRevision: number,
  patch: SessionMutationPatch,
): Promise<CommitPatchResult> {
  const state = { filePath };
  let outcome: CommitPatchResult | undefined;
  await lockedMutateJsonWithFallback(
    state,
    async () => {
      const current = await readSessionRecord(state.filePath);
      const currentRevision = current.revision ?? 0;
      if (currentRevision !== expectedRevision) {
        outcome = { outcome: "conflict", current };
        return current;
      }
      const next: SessionRecord = {
        ...current,
        revision: currentRevision + 1,
        updatedAt: new Date().toISOString(),
      };
      if (patch.messages) next.messages = patch.messages;
      if (patch.summaries) next.summaries = patch.summaries;
      if (patch.compactedFrom) next.compactedFrom = patch.compactedFrom;
      if (patch.clearFailure) next.lastFailureKind = undefined;
      outcome = { outcome: "committed", record: next };
      return next;
    },
    () => fallbackSessionPath(state.filePath),
  );
  // fn() above always sets `outcome` before returning, so this is unreachable in practice; the
  // fallback keeps the return type sound without asserting.
  return outcome ?? { outcome: "conflict", current: await readSessionRecord(state.filePath) };
}

/** Plan 121 §3.1 (invariant 16): bump `revision` on every save under the same file lock,
 * reading the current on-disk value first so concurrent writers (any process, any call site)
 * always advance strictly past whatever is currently persisted — even though the writer's own
 * content still wins (unchanged blind-overwrite semantics for every existing `save()` caller).
 * This is what makes `commitSessionPatch`'s CAS check meaningful: a plain save that happens
 * while a compaction is computing in the background is guaranteed to advance the revision the
 * compaction later checks against. */
export async function nextRevision(filePath: string, fallbackRevision: number): Promise<number> {
  try {
    const current = await readSessionRecord(filePath);
    return (current.revision ?? 0) + 1;
  } catch {
    return fallbackRevision + 1;
  }
}

export interface RunLease {
  ownerDigest: string;
  expiresAt: string;
}

export function isLeaseActive(lease: RunLease | undefined, now: number = Date.now()): boolean {
  if (!lease) return false;
  const expiry = Date.parse(lease.expiresAt);
  return Number.isFinite(expiry) && expiry > now;
}

export type LeaseAcquireResult =
  | { outcome: "acquired"; lease: RunLease }
  | { outcome: "busy"; lease: RunLease };

/**
 * Plan 121 §3.1 (Plan 120 §8.4): acquire the session's active-run lease under CAS. Succeeds
 * immediately when there is no lease, the existing lease has expired, or it is already owned by
 * `ownerDigest` (re-entrant renew-as-acquire). Returns `busy` with the current lease when a
 * different, still-active owner holds it — callers must not steal a non-expired lease.
 */
export async function acquireRunLease(filePath: string, ownerDigest: string, ttlMs: number): Promise<LeaseAcquireResult> {
  const state = { filePath };
  let outcome: LeaseAcquireResult | undefined;
  await lockedMutateJsonWithFallback(
    state,
    async () => {
      const current = await readSessionRecord(state.filePath);
      if (isLeaseActive(current.activeRunLease) && current.activeRunLease!.ownerDigest !== ownerDigest) {
        outcome = { outcome: "busy", lease: current.activeRunLease! };
        return current;
      }
      const lease: RunLease = { ownerDigest, expiresAt: new Date(Date.now() + ttlMs).toISOString() };
      outcome = { outcome: "acquired", lease };
      return { ...current, activeRunLease: lease, revision: (current.revision ?? 0) + 1, updatedAt: new Date().toISOString() };
    },
    () => fallbackSessionPath(state.filePath),
  );
  return outcome ?? { outcome: "busy", lease: { ownerDigest: "unknown", expiresAt: new Date().toISOString() } };
}

/** Extend an already-held lease's expiry. Returns false (no-op) if the lease expired or was
 * reassigned to a different owner in the meantime — the caller must treat that as lease loss. */
export async function renewRunLease(filePath: string, ownerDigest: string, ttlMs: number): Promise<boolean> {
  const state = { filePath };
  let renewed = false;
  await lockedMutateJsonWithFallback(
    state,
    async () => {
      const current = await readSessionRecord(state.filePath);
      // Honor the documented contract: a lease that already EXPIRED is lost even to its own owner —
      // renewing it would silently defeat the TTL. `isLeaseActive` also covers the reassigned/absent cases.
      if (!isLeaseActive(current.activeRunLease) || current.activeRunLease!.ownerDigest !== ownerDigest) return current;
      renewed = true;
      const lease: RunLease = { ownerDigest, expiresAt: new Date(Date.now() + ttlMs).toISOString() };
      return { ...current, activeRunLease: lease, revision: (current.revision ?? 0) + 1, updatedAt: new Date().toISOString() };
    },
    () => fallbackSessionPath(state.filePath),
  );
  return renewed;
}

/** Best-effort release: clears the lease only if still owned by `ownerDigest` (crash-safe — never
 * steals or clears a lease some other owner has since acquired). */
export async function releaseRunLease(filePath: string, ownerDigest: string): Promise<void> {
  const state = { filePath };
  await lockedMutateJsonWithFallback(
    state,
    async () => {
      const current = await readSessionRecord(state.filePath);
      if (!current.activeRunLease || current.activeRunLease.ownerDigest !== ownerDigest) return current;
      return { ...current, activeRunLease: undefined, revision: (current.revision ?? 0) + 1, updatedAt: new Date().toISOString() };
    },
    () => fallbackSessionPath(state.filePath),
  );
}
