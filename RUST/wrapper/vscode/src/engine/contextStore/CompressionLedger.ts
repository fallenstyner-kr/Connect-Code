/**
 * 압축 블록 원장(v5) — Plan 172 §4 · §8 · §9. 블록 행 · 자식 표 CRUD, 세 단계 커밋의 DB 쪽(단계 A `stageFold` · 단계 C `finalizeFold`), 세션 적재
 * 직후 조정(`reconcile`), 저장 뒤 내구성 결합(`bindDurable`), 무결성 검사(doctor).
 *
 * - **원본을 잃지 않는다(INV-01 · 02)**: 블록은 원장 메시지 ID(또는 블록 ID)를 가리킬 뿐이고 원장 행은 지우지 않는다. 단계 A 는 자식 원장 행의
 *   `original_sha256` 으로 원천 digest 를 다시 계산해 호출자의 기대값과 대조하고(`assertLedgerDigest`), 다른 활성 · 대기 블록의 자식과 겹치면
 *   거절한다(`assertNoActiveOverlap`). 자식이 하나라도 원장에 없으면 블록을 만들지 않는다.
 * - **CAS(§8.2)**: 단계 A 는 `BEGIN IMMEDIATE` 안에서 `sessions.version` 을 기대값으로 올린다(`changes !== 1` → `version-conflict`). 이벤트 기록은
 *   버전을 올리지 않는다(Plan 168 §10) — 저널이 블록 커밋을 충돌시키지 않는다.
 * - **사실 이벤트는 단계 C 에서만**: `compression_committed` · `compression_rejected` · `compression_reconciled` · `compression_audit` 은 Plan 171 의
 *   `EventJournal.flush()` → `BEGIN IMMEDIATE` → `appendInTransaction` 순서로 같은 트랜잭션에 남긴다(직접 INSERT 금지, occurrenceId 는 블록 ID 로
 *   안정). 저널이 없으면 상태 전환만 한다.
 * - **미완 블록은 색인하지 않는다**: 단계 A 는 `index_state='skipped'`, 단계 C 의 `active` 전환이 같은 트랜잭션에서 `pending` 으로 바꾸고
 *   트랜잭션 뒤 색인기에 알린다. `rejected` · `orphaned` 는 `skipped` 그대로.
 * - **조정(§8.3 · §8.5)**: 판정 근거는 언제나 저장된 세션 파일(호스트가 방금 적재한 기록)이다. 블록의 `session_file` 이 이번 적재 경로와 다르면
 *   건드리지 않는다. writer 가 살아 있으면 건드리지 않는다 — 다른 프로세스는 `process.kill(pid, 0)` 이 ESRCH 가 아니고(EPERM · 판별 실패 포함)
 *   그 저장소의 열기 표지 `open.<pid>` 가 같은 writer ID 를 말할 때만 살아 있다(독립 리뷰 F3 — PID 재사용).
 *   표지에 호스트 식별(호스트 이름 해시 + 부팅 시각)이 있고 그것이 이 호스트가 아니면(WSL `/mnt/c` · 컨테이너 bind mount 로 같은 저장소를
 *   연 다른 호스트 — PID 공간이 다르다) PID 로 판정하지 않고 표지 수정 시각 기준 만료(`FOREIGN_MARKER_TTL_MS`) 전이면 살아 있다(갭 보고서 F3 잔존).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 판정은 반환값(코드 · 건수)과 저널 이벤트(블록 ID · 코드 · 건수만, 원문 없음)로만 나간다. 블록 행의
 * `summary_text` · `facts_json` · `quality_json` 은 호출자가 `redactSecretValues` 를 지난 저장본만 넘긴다. 실패는 분류된 `FoldStageError` /
 * `ContextStoreError` 로 호출자에게 가고, 호출자는 기존 capsule 경로로 강등하거나 작업 뷰를 그대로 둔다(무해).
 */
import { createHash, randomUUID } from "node:crypto";
import { lstatSync, readFileSync, readlinkSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import type { EventCandidate, EventJournal } from "./EventJournal.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, type SqliteHandle } from "./SqliteDriver.js";
import { parseStoredFacts, type QualityReport, type SummaryFacts } from "./SummaryQualityGate.js";
import { ContextStoreError } from "./types.js";

export type CompressionTier = 1 | 2 | 3;
export type BlockStatus = "pending" | "active" | "superseded" | "rejected" | "orphaned";
export type ViewDurability = "memory" | "durable";

export interface BlockAnchors {
  goalId?: string;
  planId?: string;
  phaseId?: string;
  multiEditId?: string;
  stopReason?: string;
}

export interface CompressionBlock {
  id: string;
  sessionId: string;
  branchId: string;
  tier: CompressionTier;
  status: BlockStatus;
  statusReason?: string;
  method: "semantic" | "deterministic";
  childMessageIds: string[];
  childBlockIds: string[];
  rangeStartSeq: number;
  rangeEndSeq: number;
  summaryText: string;
  facts: SummaryFacts;
  anchors?: BlockAnchors;
  inputTokenEstimate: number;
  summaryTokenEstimate: number;
  sourceDigest: string;
  summaryDigest: string;
  qualityScore?: number;
  qualityReport?: QualityReport;
  modelId: string;
  attempt: number;
  lowUtility: boolean;
  ownerRunId?: string;
  writerId?: string;
  viewDigest?: string;
  viewDurability: ViewDurability;
  sessionFile?: string;
  storeGeneration?: number;
  createdAt: string;
  version: number;
}

/** 감사 데이터(§7.4) — 검사 항목 · 코드 · 건수 · 정책 판만. 원문 없음. */
export interface CompressionAuditData {
  counts: Record<string, number>;
  policyVersion: string;
  method: "semantic" | "deterministic";
  tier: CompressionTier;
  /** 보호 판정 이유별 수(§5). */
  protectedReasons?: Record<string, number>;
  /** 품질 사유 코드(§7.2). */
  reasons?: string[];
}

export interface FoldCommitInput {
  sessionId: string;
  branchId: string;
  /** 단계 0 sync 가 돌려준 원장 버전(`SyncResult.version`, Plan 168 §21.6). */
  expectedVersion: number;
  expectedSourceDigest: string;
  range: { startSeq: number; endSeq: number };
  block: CompressionBlock;
  audit: CompressionAuditData;
  manual: boolean;
  /** 수동 `/compact` — `Session` 이 아는 자기 파일 경로. 없으면 `sessions.last_session_file`(§8.3). */
  sessionFilePath?: string;
}

export type FoldOutcome =
  | { kind: "applied"; durability: ViewDurability; auditReason?: "blind-save-fallback" }
  | { kind: "view-conflict" };

export type FoldStageCode = "version-conflict" | "digest-mismatch" | "overlap" | "no-session-file" | "child-not-active" | "store-error";

/** 단계 A 의 거절 — 블록은 기록되지 않았고 작업 뷰는 그대로다. */
export class FoldStageError extends Error {
  constructor(readonly code: FoldStageCode) {
    super(code);
    this.name = "FoldStageError";
  }
}

export interface ReconcileReport {
  examined: number;
  durable: number;
  activated: number;
  orphaned: number;
  skippedAlive: number;
  otherFile: number;
}

export interface BlockIntegrity {
  counts: Record<BlockStatus, number>;
  memoryActive: number;
  missingChildren: number;
  overlaps: number;
  cycles: number;
  /**
   * INV-02(G-11): 블록을 쓴 세션에서 작업 뷰 밖(`compacted-out`)으로 나간 원본(system 제외, head 계보) 중 어느 활성 블록 자손으로도 닿지 않는 수.
   * 강등 capsule 이 뺀 원문을 블록으로 기록하지 못한 경우 · 옛 판이 남긴 상태다. 다음 블록 압축이 자식으로 거둔다.
   */
  unattributed: number;
}

const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;
const ID_CHUNK = 200;
/** 이 프로세스의 writer 식별 — `w:<pid>:<nonce>`(§8.5). 같은 PID 를 다시 쓴 다른 프로세스와 구별한다. */
const PROCESS_NONCE = randomUUID().replace(/-/g, "").slice(0, 12);
export const PROCESS_WRITER_ID = `w:${process.pid}:${PROCESS_NONCE}`;
/** 이 프로세스에서 아직 단계 C 를 끝내지 않은 블록 — 조정이 같은 프로세스의 진행 중인 압축을 건드리지 않게. */
const inFlightBlocks = new Set<string>();

export function noteBlockInFlight(blockId: string, inFlight: boolean): void {
  if (inFlight) inFlightBlocks.add(blockId);
  else inFlightBlocks.delete(blockId);
}

/** 세션 파일 경로의 비교 키(§8.3) — 절대 경로, Windows 는 드라이브 문자 대문자(같은 파일이 호스트마다 다른 철자로 와도 같은 키). */
export function sessionFileKey(filePath: string): string {
  const absolute = path.resolve(filePath);
  return process.platform === "win32" ? absolute.replace(/^[a-z]:/, (drive) => drive.toUpperCase()) : absolute;
}

function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

/** 원천 digest(§4.1) — `sha256(branchId + 자식 종류 · id · 해시 · 순서)`. */
export function sourceDigestOf(branchId: string, children: ReadonlyArray<{ type: "message" | "block"; id: string; hash: string }>): string {
  return sha256(`${branchId}\n${children.map((child, index) => `${index}:${child.type}:${child.id}:${child.hash}`).join("\n")}`);
}

export function summaryDigestOf(summaryText: string, facts: SummaryFacts): string {
  return sha256(`${summaryText}\n${JSON.stringify(facts)}`);
}

function chunked<T>(items: readonly T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += size) out.push(items.slice(i, i + size));
  return out;
}

/**
 * writer 가 살아 있는가(§8.5, AGENTS.md §8.3.6 — 살아 있지 않음을 확인하기 전에는 "죽었다" 고 하지 않는다). 같은 프로세스면 단계 C 를 아직 끝내지
 * 않은 블록만 살아 있다(이 프로세스의 그 run 은 끝났다 — 같은 세션의 run 은 lease 로 하나뿐이다). 다른 프로세스면 `kill(pid, 0)` 이 ESRCH 일 때만
 * 죽었다고 본다. 모양을 모르는 식별자는 살아 있음.
 */
export function writerAlive(writerId: string | undefined, blockId: string, storeDir?: string): boolean {
  if (!writerId) return false;
  const match = /^w:(\d+):([0-9a-f]{1,32})$/.exec(writerId);
  if (!match) return true;
  if (writerId === PROCESS_WRITER_ID) return inFlightBlocks.has(blockId);
  const pid = Number(match[1]);
  if (!Number.isSafeInteger(pid) || pid <= 0) return true;
  if (pid === process.pid) return false;
  // F3 잔존: 다른 호스트의 표지면 그 PID 는 이 호스트의 PID 공간이 아니다 — `kill(pid, 0)` 의 ESRCH 를 믿지 않고 만료 시간으로만.
  // 리뷰 L6: 만료 전이어도 그 표지가 이 블록을 쓴 writer 일 때만 살아 있다(writer ID 가 없는 표지는 살아 있음 — 거짓 "죽었다" 를 피한다).
  const foreign = storeDir ? foreignMarkerState(storeDir, pid) : undefined;
  if (foreign) return foreign.state === "fresh" && (foreign.writerId === undefined || foreign.writerId === writerId);
  try {
    process.kill(pid, 0);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ESRCH") return false;
  }
  // 독립 리뷰 F3: PID 는 재사용된다. 블록을 쓴 프로세스는 이 저장소를 열고 있었고, 연 프로세스는 `open.<pid>` 표지에 자기 writer ID 를 남긴다
  // (ContextStore). 표지가 없으면 그 PID 의 지금 프로세스는 이 저장소의 writer 가 아니다. 표지가 다른 writer ID 를 말하면 재사용이다. 표지에
  // writer ID 가 없거나(이전 판이 쓴 표지) 읽기 실패는 살아 있음 — 거짓 "죽었다" 를 피한다(AGENTS.md §8.3.6).
  if (!storeDir) return true;
  let marker: unknown;
  try {
    marker = JSON.parse(readFileSync(path.join(storeDir, `open.${pid}`), "utf8"));
  } catch (error) {
    return (error as NodeJS.ErrnoException)?.code !== "ENOENT";
  }
  const markerWriter = marker && typeof marker === "object" ? (marker as { writerId?: unknown }).writerId : undefined;
  return typeof markerWriter === "string" ? markerWriter === writerId : true;
}

/**
 * 이 프로세스의 호스트 식별(갭 보고서 F3 잔존 · 리뷰 M2) — 열기 표지 `open.<pid>` 의 `host`.
 *
 * - `id` = 플랫폼 + 호스트 이름 + (Linux) PID 네임스페이스의 해시(원문은 남기지 않는다 — 표지는 작업공간 안의 파일이다). WSL `/mnt/c` 는 플랫폼이(linux ↔ win32), 컨테이너
 *   bind mount 는 호스트 이름이 다르다. 벽시계 부팅 시각은 넣지 않는다 — NTP 보정 · 시간 변경 뒤 같은 호스트를 다른 호스트로 오판하면 격리 ·
 *   `purge --all` 이 24시간 막혔다(리뷰 M2).
 * - `boot` = Linux 의 `/proc/sys/kernel/random/boot_id` 해시(없으면 생략). 같은 호스트에서 boot 가 다르면 **지난 부팅의 표지**다 — 그 프로세스는
 *   확실히 죽었다(PID 판정보다 강한 증거). 컨테이너는 호스트 커널의 boot_id 를 공유하므로 id(호스트 이름)로 구별한다.
 * - `bootedAt` = `Date.now() − uptime`(보조 정보 — 판정에 쓰지 않는다).
 */
/**
 * 리뷰 R4: Linux 의 PID 네임스페이스(`readlink /proc/self/ns/pid` — 예 `pid:[4026531836]`). 호스트 이름 · boot_id 가 같아도 PID 공간이 다른 경우
 * (`--network=host` 컨테이너, 같은 커널의 WSL2 배포판 둘)를 구별한다. 다른 플랫폼 · 읽기 실패는 `undefined`.
 */
function pidNamespace(): string | undefined {
  if (process.platform !== "linux") return undefined;
  try {
    return readlinkSync("/proc/self/ns/pid");
  } catch {
    return undefined;
  }
}

function bootIdentity(): string | undefined {
  if (process.platform !== "linux") return undefined;
  try {
    const raw = readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim();
    return raw ? createHash("sha256").update(raw).digest("hex").slice(0, 16) : undefined;
  } catch {
    return undefined;
  }
}

export interface HostIdentity {
  id: string;
  boot?: string;
  bootedAt: number;
}

export const PROCESS_HOST: HostIdentity = (() => {
  const boot = bootIdentity();
  return {
    id: createHash("sha256").update(`connect-code-host:${process.platform}:${os.hostname()}:${pidNamespace() ?? ""}`).digest("hex").slice(0, 16),
    ...(boot ? { boot } : {}),
    bootedAt: Math.round(Date.now() - os.uptime() * 1000),
  };
})();
/** 다른 호스트 표지의 만료 — 표지 파일 수정 시각 기준. 주인 프로세스는 `MARKER_REFRESH_MS` 마다 수정 시각을 갱신한다(ContextStore 타이머 · 쓰기). */
export const FOREIGN_MARKER_TTL_MS = 24 * 60 * 60 * 1000;
export const MARKER_REFRESH_MS = 60 * 60 * 1000;

/**
 * 표지의 `host` 와 `self` 의 관계 — `foreign`(다른 호스트) · `previous-boot`(같은 호스트의 지난 부팅) · `same`. 모양을 모르거나 없으면(이전 판의 표지)
 * `undefined`(종전 PID 판정). 순수.
 */
export function hostRelation(marker: unknown, self: HostIdentity = PROCESS_HOST): "foreign" | "previous-boot" | "same" | undefined {
  const host = marker && typeof marker === "object" ? (marker as { host?: unknown }).host : undefined;
  if (!host || typeof host !== "object") return undefined;
  const { id, boot } = host as { id?: unknown; boot?: unknown };
  if (typeof id !== "string") return undefined;
  if (id !== self.id) return "foreign";
  if (typeof boot === "string" && typeof self.boot === "string" && boot !== self.boot) return "previous-boot";
  return "same";
}

/**
 * `open.<pid>` 가 다른 호스트(또는 지난 부팅)의 표지면 그 판정과 표지의 writer ID, 아니면(없음 · 같은 호스트 · 이전 판 · 링크 · 읽기 실패)
 * `undefined`. `fresh` = 다른 호스트 · 만료 전, `expired` = 다른 호스트 · 만료, `previous-boot` = 같은 호스트의 지난 부팅(죽음). 링크는 따라가지
 * 않는다(lstat — 심어 둔 링크의 수정 시각으로 생존을 꾸미지 못하게).
 */
export function foreignMarkerState(storeDir: string, pid: number, now: number = Date.now()): { state: "fresh" | "expired" | "previous-boot"; writerId?: string } | undefined {
  const file = path.join(storeDir, `open.${pid}`);
  try {
    const info = lstatSync(file);
    if (!info.isFile()) return undefined;
    const marker = JSON.parse(readFileSync(file, "utf8")) as unknown;
    const relation = hostRelation(marker);
    if (relation !== "foreign" && relation !== "previous-boot") return undefined;
    const writer = (marker as { writerId?: unknown }).writerId;
    const writerId = typeof writer === "string" ? { writerId: writer } : {};
    if (relation === "previous-boot") return { state: "previous-boot", ...writerId };
    return { state: now - info.mtimeMs < FOREIGN_MARKER_TTL_MS ? "fresh" : "expired", ...writerId };
  } catch {
    return undefined;
  }
}

export class CompressionLedger {
  constructor(private readonly store: ContextStore, readonly scope: ProjectScope) {}

  private get projectId(): string {
    return this.scope.projectId;
  }

  private db(): SqliteHandle {
    return this.store.handle();
  }

  // ── 읽기 ────────────────────────────────────────────────────────────────

  private rowToBlock(row: Record<string, unknown>): CompressionBlock | undefined {
    const facts = parseStoredFacts(String(row.facts_json ?? ""));
    if (!facts) return undefined;
    const children = this.db().prepare("SELECT child_type, child_id FROM compression_children WHERE project_id = ? AND block_id = ? ORDER BY position").all(this.projectId, String(row.block_id));
    let anchors: BlockAnchors | undefined;
    let quality: QualityReport | undefined;
    try {
      anchors = typeof row.anchors_json === "string" ? JSON.parse(row.anchors_json) as BlockAnchors : undefined;
    } catch {
      anchors = undefined;
    }
    try {
      quality = typeof row.quality_json === "string" ? JSON.parse(row.quality_json) as QualityReport : undefined;
    } catch {
      quality = undefined;
    }
    const tier = Number(row.tier);
    return {
      id: String(row.block_id),
      sessionId: String(row.session_id),
      branchId: String(row.branch_id),
      tier: (tier === 2 || tier === 3 ? tier : 1) as CompressionTier,
      status: String(row.status) as BlockStatus,
      ...(typeof row.status_reason === "string" ? { statusReason: row.status_reason } : {}),
      method: String(row.method) === "deterministic" ? "deterministic" : "semantic",
      childMessageIds: children.filter((child) => child.child_type === "message").map((child) => String(child.child_id)),
      childBlockIds: children.filter((child) => child.child_type === "block").map((child) => String(child.child_id)),
      rangeStartSeq: Number(row.range_start),
      rangeEndSeq: Number(row.range_end),
      summaryText: String(row.summary_text),
      facts,
      ...(anchors ? { anchors } : {}),
      inputTokenEstimate: Number(row.input_tokens) || 0,
      summaryTokenEstimate: Number(row.summary_tokens) || 0,
      sourceDigest: String(row.source_digest),
      summaryDigest: String(row.summary_digest),
      ...(row.quality_score !== null && row.quality_score !== undefined ? { qualityScore: Number(row.quality_score) } : {}),
      ...(quality ? { qualityReport: quality } : {}),
      modelId: String(row.model_id),
      attempt: Number(row.attempt) || 1,
      lowUtility: Number(row.low_utility) === 1,
      ...(typeof row.owner_run_id === "string" ? { ownerRunId: row.owner_run_id } : {}),
      ...(typeof row.writer_id === "string" ? { writerId: row.writer_id } : {}),
      ...(typeof row.view_digest === "string" ? { viewDigest: row.view_digest } : {}),
      viewDurability: String(row.view_durability) === "durable" ? "durable" : "memory",
      ...(typeof row.session_file === "string" ? { sessionFile: row.session_file } : {}),
      ...(row.store_generation !== null && row.store_generation !== undefined ? { storeGeneration: Number(row.store_generation) } : {}),
      createdAt: String(row.created_at),
      version: Number(row.version) || 0,
    };
  }

  /** 블록 하나(이 프로젝트 범위). 모양이 틀린 행은 `undefined`. */
  get(blockId: string): CompressionBlock | undefined {
    if (typeof blockId !== "string" || !/^blk_[0-9a-z]{9}_[0-9a-f]{8}$/.test(blockId)) return undefined;
    const row = this.db().prepare("SELECT * FROM compression_blocks WHERE project_id = ? AND block_id = ?").get(this.projectId, blockId);
    return row ? this.rowToBlock(row) : undefined;
  }

  /** 세션의 블록 — 상태로 거른다. range_start 순. */
  list(sessionId: string, statuses: readonly BlockStatus[] = ["active"]): CompressionBlock[] {
    const placeholders = statuses.map(() => "?").join(",");
    return this.db().prepare(`SELECT * FROM compression_blocks WHERE project_id = ? AND session_id = ? AND status IN (${placeholders}) ORDER BY range_start, created_at`)
      .all(this.projectId, sessionId, ...statuses)
      .map((row) => this.rowToBlock(row))
      .filter((block): block is CompressionBlock => block !== undefined);
  }

  /** 같은 원천 digest 의 저효용 거절이 있었나(§7.4 FR-17 사전 효용 — 있으면 모델을 부르지 않는다). */
  lowUtilityBefore(sessionId: string, sourceDigest: string): boolean {
    return this.db().prepare("SELECT 1 AS present FROM compression_blocks WHERE project_id = ? AND session_id = ? AND source_digest = ? AND low_utility = 1 LIMIT 1")
      .get(this.projectId, sessionId, sourceDigest) !== undefined;
  }

  /** 원장 메시지의 원문 해시 · seq · 브랜치(자식 대조 · 범위 좌표). 없는 ID 는 빠진다. */
  messageRows(sessionId: string, ids: readonly string[]): Map<string, { hash: string; seq: number; branchId: string; role: string; origin: string; sensitivity: string; redacted: boolean }> {
    const out = new Map<string, { hash: string; seq: number; branchId: string; role: string; origin: string; sensitivity: string; redacted: boolean }>();
    for (const group of chunked([...new Set(ids)], ID_CHUNK)) {
      const rows = this.db().prepare(
        `SELECT message_id, original_sha256, seq, branch_id, role, origin, sensitivity, redacted FROM messages WHERE project_id = ? AND session_id = ? AND message_id IN (${group.map(() => "?").join(",")})`,
      ).all(this.projectId, sessionId, ...group);
      for (const row of rows) {
        out.set(String(row.message_id), {
          hash: String(row.original_sha256), seq: Number(row.seq), branchId: String(row.branch_id), role: String(row.role), origin: String(row.origin),
          sensitivity: String(row.sensitivity), redacted: Number(row.redacted) === 1,
        });
      }
    }
    return out;
  }

  /** `sessions.last_session_file`(§8.3) — 없으면 `undefined`. */
  lastSessionFile(sessionId: string): string | undefined {
    const row = this.db().prepare("SELECT last_session_file FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    return typeof row?.last_session_file === "string" && row.last_session_file.length > 0 ? row.last_session_file : undefined;
  }

  /** 지금 원장 행으로 다시 계산한 원천 digest(§4.1). 자식이 하나라도 없으면 `undefined`. */
  recomputeSourceDigest(block: Pick<CompressionBlock, "sessionId" | "branchId" | "childMessageIds" | "childBlockIds" | "tier">): string | undefined {
    if (block.tier === 1) {
      const rows = this.messageRows(block.sessionId, block.childMessageIds);
      if (rows.size !== new Set(block.childMessageIds).size) return undefined;
      return sourceDigestOf(block.branchId, block.childMessageIds.map((id) => ({ type: "message" as const, id, hash: rows.get(id)!.hash })));
    }
    const children: Array<{ type: "block"; id: string; hash: string }> = [];
    for (const id of block.childBlockIds) {
      const row = this.db().prepare("SELECT summary_digest FROM compression_blocks WHERE project_id = ? AND block_id = ? AND session_id = ?").get(this.projectId, id, block.sessionId);
      if (!row) return undefined;
      children.push({ type: "block", id, hash: String(row.summary_digest) });
    }
    return sourceDigestOf(block.branchId, children);
  }

  /**
   * 렌더해도 되는 활성 블록인가(V-22 — undo 뒤 옛 브랜치 블록은 렌더하지 않는다): 이 세션 · `active` · 원천 digest 가 지금 원장과 같다 · 저장소 세대가
   * 같다.
   */
  verifyRenderable(blockId: string, sessionId: string): CompressionBlock | undefined {
    const block = this.get(blockId);
    if (!block || block.sessionId !== sessionId || block.status !== "active") return undefined;
    if (block.storeGeneration !== undefined && block.storeGeneration !== this.store.generation) return undefined;
    if (this.recomputeSourceDigest(block) !== block.sourceDigest) return undefined;
    // 독립 리뷰 의심(V-22): 원천 digest 는 블록이 만들어진 브랜치 기준이라, 되감기로 다른 브랜치가 head 가 돼도 같은 자식 해시면 통과했다 — 블록의
    // 브랜치가 지금 head 의 계보(head 또는 그 조상)에 있어야 렌더한다.
    if (!this.branchInHeadLineage(sessionId, block.branchId, block.rangeEndSeq)) return undefined;
    return block;
  }

  /**
   * 블록(그 브랜치 · 범위 끝 seq)이 세션의 지금 head 계보 안인가 — head 이거나, 조상이면 head 쪽 자식들이 갈라진 지점(`fork_after_seq` 의 최소)
   * 이전에 범위가 끝나야 한다(분기점 뒤의 조상 꼬리는 head 에서 보이지 않는다). 세션 · 브랜치 행이 없으면 b0 만 계보다. 깊이 상한 32.
   */
  private branchInHeadLineage(sessionId: string, branchId: string, rangeEndSeq: number): boolean {
    const db = this.db();
    const session = db.prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    let current: string | undefined = typeof session?.head_branch === "string" ? session.head_branch : "b0";
    let cutoff = Number.POSITIVE_INFINITY;
    for (let depth = 0; current && depth < 32; depth += 1) {
      if (current === branchId) return rangeEndSeq <= cutoff;
      const row = db.prepare("SELECT parent_branch_id, fork_after_seq FROM branches WHERE project_id = ? AND session_id = ? AND branch_id = ?").get(this.projectId, sessionId, current);
      if (row?.fork_after_seq !== null && row?.fork_after_seq !== undefined) cutoff = Math.min(cutoff, Number(row.fork_after_seq));
      current = typeof row?.parent_branch_id === "string" ? row.parent_branch_id : undefined;
    }
    return false;
  }

  // ── 단계 A(§8.2) ─────────────────────────────────────────────────────────

  /**
   * 단계 A — 버전 CAS · 원천 digest 대조 · 겹침 검사 · `pending` 블록(+ 자식) 기록을 한 트랜잭션에서. 사실 이벤트는 쓰지 않는다. 실패하면 블록은
   * 기록되지 않는다(`FoldStageError`). 돌려주는 `version` 은 CAS 뒤의 세션 버전(다음 단계 A 의 기대값).
   */
  stageFold(input: FoldCommitInput): { pendingBlockId: string; version: number; sessionFile: string } {
    const db = this.db();
    try {
      return withImmediateTransaction(db, () => {
        const sessionFile = input.sessionFilePath ? sessionFileKey(input.sessionFilePath) : this.lastSessionFile(input.sessionId);
        if (!sessionFile) throw new FoldStageError("no-session-file");
        const cas = db.prepare("UPDATE sessions SET version = version + 1, updated_at = ? WHERE project_id = ? AND session_id = ? AND version = ?")
          .run(this.store.now(), this.projectId, input.sessionId, input.expectedVersion);
        if (Number(cas.changes) !== 1) throw new FoldStageError("version-conflict");
        this.assertLedgerDigest(input);
        this.assertNoActiveOverlap(input);
        this.insertBlock(input.block, { status: "pending", durability: "memory", indexState: "skipped", sessionFile });
        return { pendingBlockId: input.block.id, version: input.expectedVersion + 1, sessionFile };
      }, SHORT_BEGIN_WAIT);
    } catch (error) {
      if (error instanceof FoldStageError) throw error;
      if (error instanceof ContextStoreError) this.store.noteFailure(error);
      throw new FoldStageError("store-error");
    } finally {
      this.store.noteWrites(1);
    }
  }

  private assertLedgerDigest(input: FoldCommitInput): void {
    const recomputed = this.recomputeSourceDigest({ ...input.block, sessionId: input.sessionId, branchId: input.branchId });
    if (!recomputed || recomputed !== input.expectedSourceDigest || recomputed !== input.block.sourceDigest) throw new FoldStageError("digest-mismatch");
  }

  private assertNoActiveOverlap(input: FoldCommitInput): void {
    const db = this.db();
    const isChildOfLive = (type: "message" | "block", ids: readonly string[]): boolean => {
      for (const group of chunked(ids, ID_CHUNK)) {
        const row = db.prepare(
          `SELECT 1 AS present FROM compression_children AS c JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id `
          + `WHERE c.project_id = ? AND c.child_type = ? AND c.child_id IN (${group.map(() => "?").join(",")}) AND b.status IN ('pending','active') LIMIT 1`,
        ).get(this.projectId, type, ...group);
        if (row) return true;
      }
      return false;
    };
    if (input.block.tier === 1) {
      if (this.wouldOverlap(input.sessionId, input.branchId, input.block.childMessageIds, input.range)) throw new FoldStageError("overlap");
      return;
    }
    if (isChildOfLive("block", input.block.childBlockIds)) throw new FoldStageError("overlap");
    // 자식은 활성 최상위이거나, 같은 압축에서 방금 단계 A 를 지난 블록(`pending` — 단계 C 가 먼저 활성으로 바꾼 뒤 이 부모가 supersede 한다).
    for (const id of input.block.childBlockIds) {
      const row = db.prepare("SELECT status, session_id FROM compression_blocks WHERE project_id = ? AND block_id = ?").get(this.projectId, id);
      if (!row || (String(row.status) !== "active" && String(row.status) !== "pending") || String(row.session_id) !== input.sessionId) throw new FoldStageError("child-not-active");
    }
  }

  /**
   * 메시지가 살아 있는(대기 · 활성) 블록의 자손인가(독립 리뷰 F4) — 직접 자식이 아니어도 그 메시지를 덮은 블록의 조상 중 하나가 대기 · 활성이면
   * 겹침이다(활성 T2 아래 superseded T1 의 자식). 재귀 CTE 로 조상을 따라 올라간다(계층 최대 3 — 깊이 상한 8).
   */
  private messagesCoveredByLive(ids: readonly string[]): boolean {
    for (const group of chunked(ids, ID_CHUNK)) {
      const row = this.db().prepare(
        "WITH RECURSIVE up(block_id, depth) AS ("
        + `SELECT c.block_id, 0 FROM compression_children AS c WHERE c.project_id = ? AND c.child_type = 'message' AND c.child_id IN (${group.map(() => "?").join(",")}) `
        + "UNION SELECT p.block_id, up.depth + 1 FROM compression_children AS p JOIN up ON p.child_type = 'block' AND p.child_id = up.block_id WHERE p.project_id = ? AND up.depth < 8) "
        + "SELECT 1 AS present FROM up JOIN compression_blocks AS b ON b.project_id = ? AND b.block_id = up.block_id WHERE b.status IN ('pending','active') LIMIT 1",
      ).get(this.projectId, ...group, this.projectId, this.projectId);
      if (row) return true;
    }
    return false;
  }

  /**
   * 이 T1 범위가 살아 있는 블록과 겹치는가 — 단계 A 의 거절 조건이고, 요약 모델을 부르기 **전에** 같은 판정을 읽기만으로 미리 본다(독립 리뷰 F7).
   * 자식 메시지의 자손 관계(F4)와, 같은 브랜치의 대기 · 활성 블록 범위(어느 계층이든 — F4: T2 · T3 범위도)의 seq 겹침(§6 규칙 6).
   */
  wouldOverlap(sessionId: string, branchId: string, messageIds: readonly string[], range: { startSeq: number; endSeq: number }): boolean {
    if (this.messagesCoveredByLive(messageIds)) return true;
    return this.db().prepare(
      "SELECT 1 AS present FROM compression_blocks WHERE project_id = ? AND session_id = ? AND branch_id = ? AND status IN ('pending','active') AND NOT (range_end < ? OR range_start > ?) LIMIT 1",
    ).get(this.projectId, sessionId, branchId, range.startSeq, range.endSeq) !== undefined;
  }

  private insertBlock(block: CompressionBlock, state: { status: BlockStatus; durability: ViewDurability; indexState: "pending" | "skipped"; sessionFile?: string; reason?: string }): void {
    const db = this.db();
    db.prepare(
      "INSERT INTO compression_blocks(project_id, block_id, session_id, branch_id, tier, status, status_reason, method, range_start, range_end, summary_text, facts_json, "
      + "anchors_json, input_tokens, summary_tokens, source_digest, summary_digest, quality_score, quality_json, model_id, attempt, low_utility, owner_run_id, writer_id, "
      + "view_digest, view_durability, session_file, store_generation, index_state, version, created_at) "
      + "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)",
    ).run(
      this.projectId, block.id, block.sessionId, block.branchId, block.tier, state.status, state.reason ?? block.statusReason ?? null, block.method,
      block.rangeStartSeq, block.rangeEndSeq, block.summaryText, JSON.stringify(block.facts), block.anchors ? JSON.stringify(block.anchors) : null,
      Math.max(0, Math.floor(block.inputTokenEstimate)), Math.max(0, Math.floor(block.summaryTokenEstimate)), block.sourceDigest, block.summaryDigest,
      block.qualityScore ?? null, block.qualityReport ? JSON.stringify(block.qualityReport) : null, block.modelId.slice(0, 200), block.attempt, block.lowUtility ? 1 : 0,
      block.ownerRunId ?? null, block.writerId ?? null, block.viewDigest ?? null, state.durability, state.sessionFile ?? block.sessionFile ?? null,
      block.storeGeneration ?? this.store.generation, state.indexState, block.createdAt,
    );
    const insertChild = db.prepare("INSERT INTO compression_children(project_id, block_id, child_type, child_id, position) VALUES (?, ?, ?, ?, ?)");
    let position = 0;
    for (const id of block.childMessageIds) insertChild.run(this.projectId, block.id, "message", id, position++);
    for (const id of block.childBlockIds) insertChild.run(this.projectId, block.id, "block", id, position++);
  }

  // ── 단계 C(§8.2) ─────────────────────────────────────────────────────────

  /**
   * 단계 C — 상태 전환과 사실 이벤트를 같은 트랜잭션으로(INV-11). `applied`: `active`(색인 대상 `pending`) · 자식 블록 supersede · 자식 메시지
   * `compacted-out` · `compression_committed` + `compression_audit`. `view-conflict`: `rejected` · `compression_rejected`. 저널 버퍼를 먼저 비운다 —
   * 트랜잭션 안에서 flush 하면 중첩 BEGIN 이다.
   */
  async finalizeFold(input: FoldCommitInput, outcome: FoldOutcome, journal: EventJournal | undefined, options: { recovered?: boolean } = {}): Promise<void> {
    if (journal) await journal.flush().catch(() => false);
    const db = this.db();
    withImmediateTransaction(db, () => {
      const blockId = input.block.id;
      if (outcome.kind === "applied") {
        const updated = db.prepare(
          "UPDATE compression_blocks SET status = 'active', view_durability = ?, status_reason = ?, index_state = 'pending', version = version + 1 "
          + "WHERE project_id = ? AND block_id = ? AND status = 'pending'",
        ).run(outcome.durability, outcome.auditReason ?? null, this.projectId, blockId);
        if (Number(updated.changes) !== 1) throw new ContextStoreError("SESSION_VERSION_CONFLICT");
        this.supersedeChildren(input.block);
        if (input.block.tier === 1) this.markViewState(input.sessionId, input.block.childMessageIds, "compacted-out");
        this.append(journal, input.sessionId, "compression_committed", {
          method: "block", blockId, tier: input.block.tier, durability: outcome.durability, children: input.block.childMessageIds.length + input.block.childBlockIds.length,
          ...(outcome.auditReason ? { auditReason: outcome.auditReason } : {}), ...(options.recovered ? { recovered: true } : {}),
        }, `block:${blockId}:committed`, input.block.ownerRunId);
        this.append(journal, input.sessionId, "compression_audit", {
          blockId, counts: input.audit.counts, method: input.audit.method, tier: input.audit.tier, policyVersion: input.audit.policyVersion,
          ...(input.audit.reasons ? { reasons: input.audit.reasons.slice(0, 20) } : {}),
          ...(input.audit.protectedReasons ? { protectedReasons: input.audit.protectedReasons } : {}),
        }, `block:${blockId}:audit`, input.block.ownerRunId);
        this.recordMetric(input);
      } else {
        db.prepare("UPDATE compression_blocks SET status = 'rejected', status_reason = 'view-conflict', version = version + 1 WHERE project_id = ? AND block_id = ? AND status = 'pending'")
          .run(this.projectId, blockId);
        this.append(journal, input.sessionId, "compression_rejected", { blockId, code: "view-conflict" }, `block:${blockId}:rejected`, input.block.ownerRunId);
      }
    }, SHORT_BEGIN_WAIT);
    this.store.noteWrites(1);
    if (outcome.kind === "applied") this.store.existingIndexer(this.projectId)?.afterBlocksActivated([input.block.id]);
  }

  private supersedeChildren(block: CompressionBlock): void {
    if (block.childBlockIds.length === 0) return;
    for (const group of chunked(block.childBlockIds, ID_CHUNK)) {
      this.db().prepare(
        `UPDATE compression_blocks SET status = 'superseded', version = version + 1 WHERE project_id = ? AND status IN ('active','pending') AND block_id IN (${group.map(() => "?").join(",")})`,
      ).run(this.projectId, ...group);
    }
  }

  private markViewState(sessionId: string, ids: readonly string[], state: "compacted-out" | "live"): void {
    for (const group of chunked(ids, ID_CHUNK)) {
      this.db().prepare(`UPDATE messages SET view_state = ? WHERE project_id = ? AND session_id = ? AND message_id IN (${group.map(() => "?").join(",")})`)
        .run(state, this.projectId, sessionId, ...group);
    }
  }

  private append(journal: EventJournal | undefined, sessionId: string, eventType: EventCandidate["eventType"], data: Record<string, unknown>, occurrenceId: string, runId?: string): void {
    if (!journal) return;
    journal.appendInTransaction({ sessionId, eventType, actor: "system", data, occurrenceId, ...(runId ? { runId } : {}) });
  }

  /** metrics 의 `compaction` 행(§7.2 · §6 끝) — 점수 · 항 · 회수 토큰 · 방법만. */
  private recordMetric(input: FoldCommitInput): void {
    const block = input.block;
    const detail = {
      blockId: block.id, tier: block.tier, method: block.method, score: block.qualityScore ?? null,
      terms: block.qualityReport?.terms ?? null, reasons: block.qualityReport?.reasons ?? [], recovered: Math.max(0, block.inputTokenEstimate - block.summaryTokenEstimate),
      attempt: block.attempt, policyVersion: block.qualityReport?.policyVersion ?? null,
    };
    this.db().prepare(
      "INSERT INTO metrics(project_id, session_id, operation, estimated_input_tokens, success, detail_json, created_at) VALUES (?, ?, 'compaction', ?, 1, ?, ?)",
    ).run(this.projectId, input.sessionId, block.inputTokenEstimate, JSON.stringify(detail), this.store.now());
  }

  /**
   * 커밋하지 않을 블록(품질 · 저효용 · 필수 검사 실패, §7.2)을 `rejected` 로 남긴다 — 원본은 그대로, 작업 뷰는 그 범위를 그대로 둔다. CAS 없이
   * (뷰를 바꾸지 않는다). 사실 이벤트 `compression_rejected`. 실패는 삼킨다(기록은 거절을 바꾸지 않는다).
   */
  async recordRejected(block: CompressionBlock, code: string, journal: EventJournal | undefined): Promise<void> {
    try {
      if (journal) await journal.flush().catch(() => false);
      const db = this.db();
      withImmediateTransaction(db, () => {
        // 독립 리뷰 F10: 같은 (세션, 원천 digest, 사유)의 거절은 한 번만 남긴다 — 같은 범위를 다시 시도할 때마다 행이 쌓이지 않게.
        const reason = code.slice(0, 64);
        const seen = db.prepare("SELECT 1 AS present FROM compression_blocks WHERE project_id = ? AND session_id = ? AND source_digest = ? AND status = 'rejected' AND status_reason = ? LIMIT 1")
          .get(this.projectId, block.sessionId, block.sourceDigest, reason);
        if (seen) return;
        this.insertBlock(block, { status: "rejected", durability: "memory", indexState: "skipped", reason });
        this.append(journal, block.sessionId, "compression_rejected", { blockId: block.id, code: reason }, `block:${block.id}:rejected`, block.ownerRunId);
      }, SHORT_BEGIN_WAIT);
      this.store.noteWrites(1);
    } catch {
      // 거절 기록 실패는 거절을 바꾸지 않는다.
    }
  }

  // ── 내구성 · 조정(§8.3 · §8.5) ─────────────────────────────────────────────

  /** `sessions.last_session_file` 을 이번 적재 경로로 — 행이 없으면 만든다. 버전은 올리지 않는다(§8.3, 단계 A 의 CAS 와 엮지 않는다). */
  noteSessionFile(sessionId: string, sessionFilePath: string): void {
    sessionFilePath = sessionFileKey(sessionFilePath);
    const now = this.store.now();
    withImmediateTransaction(this.db(), () => {
      this.db().prepare("INSERT INTO projects(project_id, canonical_root, display_name, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(project_id) DO NOTHING")
        .run(this.projectId, this.scope.root.canonicalRoot, this.scope.displayName, now);
      this.db().prepare(
        "INSERT INTO sessions(project_id, session_id, last_session_file, created_at, updated_at) VALUES (?, ?, ?, ?, ?) "
        + "ON CONFLICT(project_id, session_id) DO UPDATE SET last_session_file = excluded.last_session_file",
      ).run(this.projectId, sessionId, sessionFilePath, now, now);
      this.db().prepare("INSERT INTO branches(project_id, session_id, branch_id, parent_branch_id, fork_after_seq, reason, created_at) VALUES (?, ?, 'b0', NULL, NULL, 'root', ?) ON CONFLICT DO NOTHING")
        .run(this.projectId, sessionId, now);
    }, SHORT_BEGIN_WAIT);
    this.store.noteWrites(1);
  }

  /** run 저장이 성공한 뒤(§8.5) — 저장된 작업 뷰가 렌더로 참조하는 `active · memory` 블록을 `durable` 로. 다른 파일의 블록은 건드리지 않는다. */
  bindDurable(sessionId: string, sessionFilePath: string, referenced: ReadonlySet<string>): number {
    sessionFilePath = sessionFileKey(sessionFilePath);
    const ids = [...referenced];
    if (ids.length === 0) return 0;
    let changed = 0;
    withImmediateTransaction(this.db(), () => {
      for (const group of chunked(ids, ID_CHUNK)) {
        changed += Number(this.db().prepare(
          `UPDATE compression_blocks SET view_durability = 'durable', version = version + 1 WHERE project_id = ? AND session_id = ? AND session_file = ? `
          + `AND status = 'active' AND view_durability = 'memory' AND block_id IN (${group.map(() => "?").join(",")})`,
        ).run(this.projectId, sessionId, sessionFilePath, ...group).changes);
      }
    }, SHORT_BEGIN_WAIT);
    this.store.noteWrites(1);
    return changed;
  }

  /**
   * 세션 적재 직후 조정(§8.3 · §8.5). `referenced` 는 저장된 세션 파일의 작업 뷰가 렌더로 참조하는 블록(구조화 필드 `blockIds`)이고
   * 그 렌더가 덮는 블록의 자손(승격으로 supersede 된 것)은 포함하지 않는다.
   *
   * - 이 파일이 만든 `pending` · `active·memory` 블록만 본다(다른 파일 경로 = 판정 근거 아님). writer 가 살아 있으면 건드리지 않는다.
   * - 참조됨: `pending` → `active·durable`(누락된 `compression_committed` 를 복구 표시와 함께), `active·memory` → `durable`.
   * - 참조 안 됨: → `orphaned`. T1 이면 자식 메시지의 `view_state` 를 `live` 로, T2·T3 면 supersede 했던 자식 블록을 `active` 로(유효 frontier).
   *   기존 사실은 지우지 않고 `compression_reconciled`(판정 주체 · 결과)를 남긴다.
   */
  async reconcile(sessionId: string, sessionFilePath: string, referenced: ReadonlySet<string>, journal: EventJournal | undefined, decidedBy = "session-load"): Promise<ReconcileReport> {
    const report: ReconcileReport = { examined: 0, durable: 0, activated: 0, orphaned: 0, skippedAlive: 0, otherFile: 0 };
    sessionFilePath = sessionFileKey(sessionFilePath);
    this.noteSessionFile(sessionId, sessionFilePath);
    const candidates = this.db().prepare(
      "SELECT * FROM compression_blocks WHERE project_id = ? AND session_id = ? AND (status = 'pending' OR (status = 'active' AND view_durability = 'memory')) ORDER BY tier DESC, created_at DESC",
    ).all(this.projectId, sessionId).map((row) => this.rowToBlock(row)).filter((block): block is CompressionBlock => block !== undefined);
    if (candidates.length === 0) return report;
    if (journal) await journal.flush().catch(() => false);
    for (const listed of candidates) {
      // 앞선 판정(부모의 활성화가 자식을 supersede)이 상태를 바꿨을 수 있다 — 지금 행으로 다시 본다.
      const block = this.get(listed.id);
      if (!block || block.status !== listed.status || (block.status === "active" && block.viewDurability !== "memory")) continue;
      report.examined += 1;
      if (block.sessionFile !== sessionFilePath) {
        report.otherFile += 1;
        continue;
      }
      if (writerAlive(block.writerId, block.id, this.store.dir)) {
        report.skippedAlive += 1;
        continue;
      }
      const isReferenced = referenced.has(block.id);
      withImmediateTransaction(this.db(), () => {
        if (isReferenced) {
          const wasPending = block.status === "pending";
          this.db().prepare(
            "UPDATE compression_blocks SET status = 'active', view_durability = 'durable', index_state = CASE WHEN status = 'pending' THEN 'pending' ELSE index_state END, version = version + 1 "
            + "WHERE project_id = ? AND block_id = ?",
          ).run(this.projectId, block.id);
          if (wasPending) {
            this.supersedeChildren(block);
            if (block.tier === 1) this.markViewState(sessionId, block.childMessageIds, "compacted-out");
            this.append(journal, sessionId, "compression_committed", { method: "block", blockId: block.id, tier: block.tier, durability: "durable", recovered: true }, `block:${block.id}:committed`, block.ownerRunId);
            report.activated += 1;
          } else {
            report.durable += 1;
          }
          this.append(journal, sessionId, "compression_reconciled", { blockId: block.id, decidedBy, outcome: wasPending ? "activated" : "durable" }, `block:${block.id}:reconciled:${wasPending ? "activated" : "durable"}`, block.ownerRunId);
        } else {
          this.orphanUnreferenced(block, sessionId, referenced, journal, decidedBy, report, 0);
        }
      }, SHORT_BEGIN_WAIT);
      this.store.noteWrites(1);
      if (isReferenced && block.status === "pending") this.store.existingIndexer(this.projectId)?.afterBlocksActivated([block.id]);
    }
    return report;
  }

  /**
   * 조정의 "참조 안 됨" 판정(트랜잭션 안) — `orphaned` 로 두고, 활성이었으면 T1 의 자식 메시지를 `live` 로, supersede 했던 자식 블록을 되살린다.
   * 독립 리뷰 F1: 되살릴 자식이 같은 압축에서 만든 memory 블록(저장 전 크래시)이고 저장된 파일이 렌더로 참조하지 않으면 같은 판정을 재귀로 한다 —
   * 그러지 않으면 렌더되지 않는 active 블록이 남아 다음 압축이 그 자식 메시지와 겹쳐 막힌다. 참조된 memory 자식은 `durable` 로, durable 자식은
   * 그대로 되살린다(이전 저장이 렌더했던 frontier). 깊이는 계층(최대 3) 안이다.
   */
  private orphanUnreferenced(block: CompressionBlock, sessionId: string, referenced: ReadonlySet<string>, journal: EventJournal | undefined, decidedBy: string, report: ReconcileReport, depth: number): void {
    this.db().prepare("UPDATE compression_blocks SET status = 'orphaned', status_reason = 'crash-unreferenced', index_state = 'skipped', version = version + 1 WHERE project_id = ? AND block_id = ?")
      .run(this.projectId, block.id);
    if (block.status === "active" || block.status === "superseded") {
      if (block.tier === 1) this.markViewState(sessionId, block.childMessageIds, "live");
      for (const childId of block.childBlockIds) {
        const child = this.get(childId);
        if (!child || child.status !== "superseded") continue;
        if (child.viewDurability === "memory" && !referenced.has(child.id) && depth < 4) {
          this.orphanUnreferenced(child, sessionId, referenced, journal, decidedBy, report, depth + 1);
          continue;
        }
        this.db().prepare(`UPDATE compression_blocks SET status = 'active'${child.viewDurability === "memory" ? ", view_durability = 'durable'" : ""}, version = version + 1 WHERE project_id = ? AND block_id = ? AND status = 'superseded'`)
          .run(this.projectId, child.id);
      }
    }
    this.append(journal, sessionId, "compression_reconciled", { blockId: block.id, decidedBy, outcome: "orphaned" }, `block:${block.id}:reconciled:orphaned`, block.ownerRunId);
    report.orphaned += 1;
  }

  /**
   * 단계 C 가 실패한 이 프로세스의 블록을 버린다(§8.5 — 지역 뷰는 호출자가 되돌렸다): `pending` → `orphaned`, 이미 `active · memory` 가 된 것은
   * `orphaned` + 자식 메시지 `live` · supersede 했던 자식 블록 `active`. 최선의 노력 — 실패하면 다음 적재의 조정이 같은 판정을 한다.
   */
  async abandon(sessionId: string, blockIds: readonly string[], journal: EventJournal | undefined, decidedBy: string): Promise<void> {
    if (journal) await journal.flush().catch(() => false);
    withImmediateTransaction(this.db(), () => {
      for (const id of [...blockIds].reverse()) {
        const block = this.get(id);
        if (!block || block.sessionId !== sessionId || block.writerId !== PROCESS_WRITER_ID) continue;
        if (block.status !== "pending" && !(block.status === "active" && block.viewDurability === "memory")) continue;
        this.db().prepare("UPDATE compression_blocks SET status = 'orphaned', status_reason = ?, index_state = 'skipped', version = version + 1 WHERE project_id = ? AND block_id = ?")
          .run(decidedBy.slice(0, 64), this.projectId, id);
        if (block.status === "active") {
          if (block.tier === 1) this.markViewState(sessionId, block.childMessageIds, "live");
          for (const group of chunked(block.childBlockIds, ID_CHUNK)) {
            this.db().prepare(`UPDATE compression_blocks SET status = 'active', version = version + 1 WHERE project_id = ? AND status = 'superseded' AND block_id IN (${group.map(() => "?").join(",")})`)
              .run(this.projectId, ...group);
          }
        }
        this.append(journal, sessionId, "compression_reconciled", { blockId: id, decidedBy: decidedBy.slice(0, 64), outcome: "orphaned" }, `block:${id}:reconciled:orphaned`, block.ownerRunId);
      }
    }, SHORT_BEGIN_WAIT);
    this.store.noteWrites(1);
  }

  // ── 무결성(doctor, §4.2) ───────────────────────────────────────────────────

  /** 다형 자식 존재 · 활성 블록끼리 자식 겹침 · 블록 순환 — 읽기만 한다. */
  integrity(): BlockIntegrity {
    const db = this.db();
    const counts: Record<BlockStatus, number> = { pending: 0, active: 0, superseded: 0, rejected: 0, orphaned: 0 };
    for (const row of db.prepare("SELECT status, COUNT(*) AS n FROM compression_blocks WHERE project_id = ? GROUP BY status").all(this.projectId)) {
      const status = String(row.status) as BlockStatus;
      if (status in counts) counts[status] = Number(row.n) || 0;
    }
    const memoryActive = Number(db.prepare("SELECT COUNT(*) AS n FROM compression_blocks WHERE project_id = ? AND status = 'active' AND view_durability = 'memory'").get(this.projectId)?.n ?? 0);
    const missingMessages = Number(db.prepare(
      "SELECT COUNT(*) AS n FROM compression_children AS c JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id "
      + "WHERE c.project_id = ? AND c.child_type = 'message' AND b.status IN ('pending','active','superseded') "
      + "AND NOT EXISTS (SELECT 1 FROM messages AS m WHERE m.project_id = c.project_id AND m.message_id = c.child_id)",
    ).get(this.projectId)?.n ?? 0);
    const missingBlocks = Number(db.prepare(
      "SELECT COUNT(*) AS n FROM compression_children AS c JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id "
      + "WHERE c.project_id = ? AND c.child_type = 'block' AND b.status IN ('pending','active','superseded') "
      + "AND NOT EXISTS (SELECT 1 FROM compression_blocks AS k WHERE k.project_id = c.project_id AND k.block_id = c.child_id)",
    ).get(this.projectId)?.n ?? 0);
    const directOverlaps = Number(db.prepare(
      "SELECT COUNT(*) AS n FROM (SELECT c.child_type, c.child_id FROM compression_children AS c JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id "
      + "WHERE c.project_id = ? AND b.status = 'active' GROUP BY c.child_type, c.child_id HAVING COUNT(*) > 1)",
    ).get(this.projectId)?.n ?? 0);
    // 순환: 블록 → 자식 블록 그래프의 DFS(깊이 상한 — 계층은 최대 3).
    const edges = new Map<string, string[]>();
    for (const row of db.prepare("SELECT block_id, child_id FROM compression_children WHERE project_id = ? AND child_type = 'block'").all(this.projectId)) {
      const list = edges.get(String(row.block_id)) ?? [];
      list.push(String(row.child_id));
      edges.set(String(row.block_id), list);
    }
    let cycles = 0;
    const state = new Map<string, 1 | 2>();
    const visit = (node: string, depth: number): void => {
      if (depth > 64) return;
      state.set(node, 1);
      for (const next of edges.get(node) ?? []) {
        const seen = state.get(next);
        if (seen === 1) cycles += 1;
        else if (seen === undefined) visit(next, depth + 1);
      }
      state.set(node, 2);
    };
    for (const node of edges.keys()) if (!state.has(node)) visit(node, 0);
    // 독립 리뷰 F4: 활성 frontier 기준 — 활성 블록들의 **자손** 메시지(T2 → 그 T1 의 메시지)가 둘 이상의 활성 블록에 걸리면 겹침이다.
    const messageChildren = new Map<string, string[]>();
    for (const row of db.prepare("SELECT block_id, child_id FROM compression_children WHERE project_id = ? AND child_type = 'message'").all(this.projectId)) {
      const list = messageChildren.get(String(row.block_id)) ?? [];
      list.push(String(row.child_id));
      messageChildren.set(String(row.block_id), list);
    }
    const coverage = new Map<string, number>();
    for (const row of db.prepare("SELECT block_id FROM compression_blocks WHERE project_id = ? AND status = 'active'").all(this.projectId)) {
      const seen = new Set<string>();
      const walk = (node: string, depth: number): void => {
        if (depth > 8) return;
        for (const id of messageChildren.get(node) ?? []) seen.add(id);
        for (const next of edges.get(node) ?? []) walk(next, depth + 1);
      };
      walk(String(row.block_id), 0);
      for (const id of seen) coverage.set(id, (coverage.get(id) ?? 0) + 1);
    }
    const frontierOverlaps = [...coverage.values()].filter((n) => n > 1).length;
    let unattributed = 0;
    for (const row of db.prepare("SELECT DISTINCT session_id FROM compression_blocks WHERE project_id = ?").all(this.projectId)) {
      unattributed += this.unattributedIn(String(row.session_id), new Set(coverage.keys())).length;
    }
    return { counts, memoryActive, missingChildren: missingMessages + missingBlocks, overlaps: Math.max(directOverlaps, frontierOverlaps), cycles, unattributed };
  }

  /**
   * INV-02(G-11): 이 세션에서 작업 뷰 밖으로 나갔으나 어느 활성 블록 자손으로도(대기 블록의 직접 자식으로도) 닿지 않는 원본 — system(`runtime`) 행은
   * 원본이 아니다. head 계보(head 와 조상의 분기점 이전)만. `beforeSeq` 를 주면 그보다 앞만. seq 순, 상한 10,000.
   */
  unattributedOriginals(sessionId: string, beforeSeq?: number): Array<{ id: string; seq: number; hash: string }> {
    return this.unattributedIn(sessionId, this.reachableFromLive(sessionId), beforeSeq);
  }

  private unattributedIn(sessionId: string, reachable: ReadonlySet<string>, beforeSeq?: number): Array<{ id: string; seq: number; hash: string }> {
    const lineage = this.headLineage(sessionId);
    const rows = this.db().prepare(
      "SELECT message_id, seq, branch_id, original_sha256 FROM messages WHERE project_id = ? AND session_id = ? AND role <> 'system' AND view_state = 'compacted-out' AND seq < ? ORDER BY seq LIMIT 10000",
    ).all(this.projectId, sessionId, beforeSeq ?? Number.MAX_SAFE_INTEGER);
    const out: Array<{ id: string; seq: number; hash: string }> = [];
    for (const row of rows) {
      const id = String(row.message_id);
      if (reachable.has(id)) continue;
      const cutoff = lineage.get(String(row.branch_id));
      if (cutoff === undefined || Number(row.seq) > cutoff) continue;
      out.push({ id, seq: Number(row.seq), hash: String(row.original_sha256) });
    }
    return out;
  }

  /** 이 세션의 활성 블록에서 아래로 닿는 메시지 + 대기 블록의 직접 자식(단계 A 와 C 사이). */
  private reachableFromLive(sessionId: string): Set<string> {
    const db = this.db();
    const children = db.prepare("SELECT child_type, child_id FROM compression_children WHERE project_id = ? AND block_id = ?");
    const out = new Set<string>();
    const walk = (blockId: string, depth: number): void => {
      if (depth > 8) return;
      for (const child of children.all(this.projectId, blockId)) {
        if (child.child_type === "message") out.add(String(child.child_id));
        else walk(String(child.child_id), depth + 1);
      }
    };
    for (const row of db.prepare("SELECT block_id FROM compression_blocks WHERE project_id = ? AND session_id = ? AND status IN ('active','pending')").all(this.projectId, sessionId)) {
      walk(String(row.block_id), 0);
    }
    return out;
  }

  /** head 계보의 브랜치 → 그 브랜치에서 head 쪽이 보는 마지막 seq(분기점 컷오프, head 는 무한). 세션 · 브랜치 행이 없으면 b0 만. 깊이 상한 32. */
  private headLineage(sessionId: string): Map<string, number> {
    const db = this.db();
    const session = db.prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(this.projectId, sessionId);
    let current: string | undefined = typeof session?.head_branch === "string" ? session.head_branch : "b0";
    let cutoff = Number.POSITIVE_INFINITY;
    const out = new Map<string, number>();
    for (let depth = 0; current && depth < 32; depth += 1) {
      out.set(current, cutoff);
      const row = db.prepare("SELECT parent_branch_id, fork_after_seq FROM branches WHERE project_id = ? AND session_id = ? AND branch_id = ?").get(this.projectId, sessionId, current);
      if (row?.fork_after_seq !== null && row?.fork_after_seq !== undefined) cutoff = Math.min(cutoff, Number(row.fork_after_seq));
      current = typeof row?.parent_branch_id === "string" ? row.parent_branch_id : undefined;
    }
    return out;
  }
}
