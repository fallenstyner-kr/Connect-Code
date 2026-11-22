import { lstat, mkdir, readFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import * as path from "node:path";
import type { EngineId, ServerProfile } from "../../config/schema.js";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 121 §3.5 (Plan 120 §6.1, §9): adaptive context-window registry. Learns a provider's real
 * token limit from a `context_overflow` error that carries an unambiguous numeric bound, keyed so a
 * limit learned for one (profile, engine, effectiveModel, config) never leaks to a different one.
 *
 * Only a DIGEST of the provider config (engine|baseUrl|model) is persisted — never the raw endpoint
 * URL or any credential ref. Stored in `.connect-code/context-windows.json` with atomic lock/write and
 * an in-lock read-merge so concurrent CLI/VSIX processes do not clobber each other's learnings.
 *
 * This module is the standalone primitive. Consuming a learned bound in `resolveWindow` and calling
 * `observe()` from the runtime's overflow handler are wired together with the §3.4 candidate
 * descriptor (per-candidate learning); see Plan 121 §3.5 "미구현(남은 범위)".
 *
 * Plan 167 보안 리뷰 M-7 (2026-10-23): the file lives inside the workspace, so a repository can ship it as a tracked file. Reads
 * therefore open only a regular file of at most 256 KiB, and keep only records that look like this code wrote them — expiry no
 * later than now + TTL (a planted "never expires" record is dropped), `updatedAt` not in the future — and at most the 64 most
 * recent. A planted small window that passes these checks is still not used by the budget: `resolveWindow` ignores cached
 * windows below `MIN_ANSWER_TOKENS × 2`. Keyed tamper-proofing (a per-install HMAC) is a follow-up.
 *
 * 로그 계약: 계측 없음 — 로거를 받지 않는다. 읽기 실패 · 믿을 수 없는 파일은 "학습 없음" 이고 던지지 않는다(`load`). 쓰기 실패는
 * `observe` 가 거절하고 호출자(런타임 overflow 갈래)가 삼킨다 — run 에 무해하다.
 */

/** Bump when the parser or record shape changes so stale-parser records are ignored on lookup. */
export const WINDOW_PARSER_VERSION = 1;
const MAX_ENTRIES = 64;
const DEFAULT_TTL_MS = 30 * 24 * 60 * 60 * 1000; // 30 days
/** Read cap — 64 records are about 20 KiB. */
const MAX_FILE_BYTES = 256 * 1024;
/** Allowance for another process' clock: an `updatedAt` further in the future, or an expiry beyond now + TTL + this, is not ours. */
const CLOCK_SKEW_MS = 5 * 60 * 1000;

/**
 * Read a workspace cache file only when it is a regular file (not a directory, device or symlink — `lstat`) of at most
 * `maxBytes`. Anything else — missing, unreadable, too large — is `undefined`; never throws. Shared with `TokenCalibrationStore`.
 */
export async function readBoundedRegularFile(file: string, maxBytes: number): Promise<string | undefined> {
  try {
    const info = await lstat(file);
    if (!info.isFile() || info.size > maxBytes) return undefined;
    const text = await readFile(file, "utf8");
    // The file may have grown between `lstat` and the read.
    return Buffer.byteLength(text, "utf8") > maxBytes ? undefined : text;
  } catch {
    return undefined;
  }
}

// Plausible LLM context band. A number outside this range is treated as a parse artifact and never
// registered, so an ambiguous error string cannot poison the registry with a garbage bound.
const MIN_PLAUSIBLE_TOKENS = 256;
const MAX_PLAUSIBLE_TOKENS = 10_000_000;

export type WindowLimitKind = "hard-max" | "observed-reject";

export interface WindowKey {
  profileId: string;
  engine: EngineId;
  effectiveModel: string;
  providerConfigDigest: string;
}

export interface ContextWindowRecord {
  windowKeyDigest: string;
  maxTokens: number;
  limitKind: WindowLimitKind;
  source: "context-overflow-error";
  parserVersion: number;
  /** Optional digest of the snapshot that produced this observation (never raw content). */
  observedSnapshotDigest?: string;
  observedAt: string;
  updatedAt: string;
  expiresAt: string;
}

interface RegistryFile {
  version: 1;
  records: ContextWindowRecord[];
}

function sha256Short(value: string): string {
  return createHash("sha256").update(value, "utf8").digest("hex").slice(0, 16);
}

/**
 * Digest of the provider config that must isolate learned bounds (a server that changes endpoint or
 * model is a different window). Raw endpoint/credential are never stored — only this digest.
 */
export function providerConfigDigest(profile: ServerProfile): string {
  return sha256Short(`${profile.engine}\u0000${profile.baseUrl}\u0000${profile.model}`);
}

export function windowKeyDigest(key: WindowKey): string {
  return sha256Short(`${key.profileId}\u0000${key.engine}\u0000${key.effectiveModel}\u0000${key.providerConfigDigest}`);
}

// Numeric limit is only registered when the number is directly bound to a context-length phrase.
// Ambiguous overflow errors ("prompt is too long", bare "413", "too many tokens") carry no such
// number and correctly yield undefined (Plan 121 §3.5: do not register ambiguous error numbers).
const LIMIT_PATTERNS: RegExp[] = [
  /maximum context length is\s*(\d[\d,]*)\s*tokens?/i,
  /maximum context length \(\s*(\d[\d,]*)\s*\)/i,
  /context window (?:of|is)\s*(\d[\d,]*)\s*tokens?/i,
];

/**
 * Extract an unambiguous numeric token limit from a `context_overflow` provider error. Returns
 * undefined when no clearly-scoped context-length number is present. When multiple numbers appear
 * ("maximum context length is 8192 tokens. However, you requested 9000"), the pattern anchors on the
 * limit phrase so the model's max — not the request size — is captured.
 */
export function parseContextOverflowLimit(message: string): { maxTokens: number; limitKind: WindowLimitKind } | undefined {
  if (!message) return undefined;
  for (const pattern of LIMIT_PATTERNS) {
    const match = message.match(pattern);
    if (match) {
      const n = Number.parseInt(match[1].replace(/,/g, ""), 10);
      if (Number.isFinite(n) && n >= MIN_PLAUSIBLE_TOKENS && n <= MAX_PLAUSIBLE_TOKENS) {
        return { maxTokens: n, limitKind: "hard-max" };
      }
    }
  }
  return undefined;
}

function isValidRecord(rec: unknown): rec is ContextWindowRecord {
  if (!rec || typeof rec !== "object") return false;
  const r = rec as Record<string, unknown>;
  return (
    typeof r.windowKeyDigest === "string" &&
    r.windowKeyDigest.length <= 64 &&
    typeof r.maxTokens === "number" &&
    Number.isFinite(r.maxTokens) &&
    r.maxTokens >= MIN_PLAUSIBLE_TOKENS &&
    r.maxTokens <= MAX_PLAUSIBLE_TOKENS &&
    (r.limitKind === "hard-max" || r.limitKind === "observed-reject") &&
    typeof r.parserVersion === "number" &&
    typeof r.expiresAt === "string" &&
    typeof r.updatedAt === "string"
  );
}

/**
 * Records a read may keep (보안 리뷰 M-7): unexpired, expiry no later than now + TTL (+ clock skew), `updatedAt` not in the
 * future, newest first, at most {@link MAX_ENTRIES}. Applied to every read — `load()` and the in-lock merge of `observe()` — so a
 * planted record neither enters memory nor survives the next write.
 */
function trustedRecords(records: ContextWindowRecord[], nowMs: number, ttlMs: number): ContextWindowRecord[] {
  return records
    .filter((rec) => {
      const expires = Date.parse(rec.expiresAt);
      const updated = Date.parse(rec.updatedAt);
      return Number.isFinite(expires) && expires > nowMs && expires <= nowMs + ttlMs + CLOCK_SKEW_MS && Number.isFinite(updated) && updated <= nowMs + CLOCK_SKEW_MS;
    })
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    .slice(0, MAX_ENTRIES);
}

export class ContextWindowRegistry {
  /** In-memory view keyed by windowKeyDigest, populated by `load()` and updated by `observe()`. */
  private records = new Map<string, ContextWindowRecord>();

  constructor(private readonly workspaceRoot: string, private readonly ttlMs: number = DEFAULT_TTL_MS) {}

  private file(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더(`prepareWorkspaceData` 전이면 기본 이름 폴더). 작업공간에는 쓰지 않는다.
    return workspaceStatePaths(this.workspaceRoot).contextWindows;
  }

  private static parse(raw: string | undefined): ContextWindowRecord[] {
    if (raw === undefined) return [];
    try {
      const parsed = JSON.parse(raw) as Partial<RegistryFile>;
      return Array.isArray(parsed.records) ? parsed.records.filter(isValidRecord) : [];
    } catch {
      return [];
    }
  }

  /** Load the persisted registry into memory, dropping expired, implausible (planted) and stale-parser records. Never throws. */
  async load(now: Date = new Date()): Promise<void> {
    this.records.clear();
    const raw = await readBoundedRegularFile(this.file(), MAX_FILE_BYTES);
    for (const rec of trustedRecords(ContextWindowRegistry.parse(raw), now.getTime(), this.ttlMs)) {
      if (rec.parserVersion === WINDOW_PARSER_VERSION) this.records.set(rec.windowKeyDigest, rec);
    }
  }

  /** Learned max tokens for a key, or undefined when unknown, expired, or from a stale parser. */
  lookup(key: WindowKey, now: Date = new Date()): number | undefined {
    const rec = this.records.get(windowKeyDigest(key));
    if (!rec) return undefined;
    if (rec.parserVersion !== WINDOW_PARSER_VERSION) return undefined;
    if (new Date(rec.expiresAt).getTime() <= now.getTime()) return undefined;
    return rec.maxTokens;
  }

  /**
   * Record a learned bound. Returns false (no write) when `maxTokens` is outside the plausible band.
   * Persists via an in-lock read-merge-write so a concurrent process's learnings are preserved; the
   * merged result is mirrored back into the in-memory map.
   */
  async observe(key: WindowKey, maxTokens: number, limitKind: WindowLimitKind, snapshotDigest?: string, now: Date = new Date()): Promise<boolean> {
    if (!Number.isFinite(maxTokens) || maxTokens < MIN_PLAUSIBLE_TOKENS || maxTokens > MAX_PLAUSIBLE_TOKENS) return false;
    const digest = windowKeyDigest(key);
    const nowMs = now.getTime();
    const nowIso = now.toISOString();
    const f = this.file();

    await withFileLock(`${f}.lock`, async () => {
      const onDisk = new Map<string, ContextWindowRecord>();
      for (const rec of trustedRecords(ContextWindowRegistry.parse(await readBoundedRegularFile(f, MAX_FILE_BYTES)), nowMs, this.ttlMs)) onDisk.set(rec.windowKeyDigest, rec);
      const prior = onDisk.get(digest) ?? this.records.get(digest);
      onDisk.set(digest, {
        windowKeyDigest: digest,
        maxTokens: Math.floor(maxTokens),
        limitKind,
        source: "context-overflow-error",
        parserVersion: WINDOW_PARSER_VERSION,
        observedSnapshotDigest: snapshotDigest,
        observedAt: prior?.observedAt ?? nowIso,
        updatedAt: nowIso,
        expiresAt: new Date(nowMs + this.ttlMs).toISOString(),
      });
      const kept = pruneLru([...onDisk.values()]);
      await mkdir(path.dirname(f), { recursive: true });
      await writeJsonAtomic(f, { version: 1, records: kept } satisfies RegistryFile);
      this.records = new Map(kept.map((rec) => [rec.windowKeyDigest, rec]));
    });
    return true;
  }
}

/** Keep the {@link MAX_ENTRIES} most-recently-updated records (LRU by `updatedAt`). */
function pruneLru(records: ContextWindowRecord[]): ContextWindowRecord[] {
  if (records.length <= MAX_ENTRIES) return records;
  return [...records].sort((a, b) => new Date(b.updatedAt).getTime() - new Date(a.updatedAt).getTime()).slice(0, MAX_ENTRIES);
}
