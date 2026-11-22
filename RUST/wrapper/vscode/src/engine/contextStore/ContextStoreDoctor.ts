/**
 * 상태 · 무결성 진단 — Plan 168 §12(`/context-store status|doctor`, CLI `doctor`, 데스크톱 진단).
 *
 * 노출 규칙(AGENTS.md §8.3.6): 화면 · doctor · 지원 번들로 나가는 것은 `reason` · `detailCode`(열거형)와 숫자뿐이다. 위치는 기본 위치
 * 상대(`.connect-code/context-store`) 또는 `<custom>` 이다. 원문 오류 · 절대 경로 · 메시지 본문을 싣지 않는다.
 *
 * `status` 는 열려 있는 저장소의 요약만 읽는다. `doctor` 는 `quick_check` · `foreign_key_check` · 고아 blob 세기(dry-run, 아무것도
 * 지우거나 쓰지 않는다) · 크기 · 회수 가능 바이트 · checkpoint 결과 · 원장 지연을 본다. `integrity_check` 는 큰 DB 에서 느리므로
 * 명시 요청(`--integrity`) 때만 한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 읽기 전용 진단이다. 결과는 반환값(줄 목록 · 구조화 보고)으로만 나간다. 진단이 실패해도 무해하다(그 항목이 `unknown`).
 */
import { classifySqliteError, readPragma, withImmediateTransaction, withStoreRetry } from "./SqliteDriver.js";
import type { ContextStoreHandle } from "./ContextStoreHost.js";
import { unavailableCause } from "./ContextStoreHost.js";
import type { CheckpointResult } from "./ContextStore.js";
import { ContextStoreError, type StoreAvailability } from "./types.js";
import type { BlockIntegrity } from "./CompressionLedger.js";
import { chunkLeftovers, indexCountsOf } from "./ContextIndexer.js";
import { SECRET_VALUE_RULES_VERSION } from "../runtime/LogRedaction.js";

/** 이 청크 수 이하면 doctor 가 FTS integrity-check 를 저절로 한다(리뷰 L-5 — 그보다 크면 `--integrity` 때만). */
export const FTS_INTEGRITY_AUTO_MAX_CHUNKS = 20_000;
/** 자동 doctor 가 청크 표 대조(rank 1)까지 하는 상한(리뷰 L7 — 그 위는 `--integrity` 때만). */
export const FTS_CONTENT_CHECK_AUTO_MAX_CHUNKS = 5_000;
/**
 * `--rebuild-fts` 가 확인 없이 도는 상한(청크). 재구축은 쓰기 잠금을 쥔 채 청크 수에 비례한다 — 리뷰 L7 실측(Windows, 부하 중): 2만 24 s, 5만 74 s,
 * 10만 159 s. 넘으면 `--yes` 를 요구하고 예상을 말한다.
 */
export const FTS_REBUILD_CONFIRM_CHUNKS = 20_000;

export interface ContextStoreStatusReport {
  enabled: boolean;
  availability: StoreAvailability;
  /** 이 런타임의 `node:sqlite` 능력 — 꺼져 있어도 "켜면 쓸 수 있는가" 를 말한다. */
  runtime: StoreAvailability;
  location?: string;
  schemaVersion?: number;
  generation?: number;
  messages?: number;
  branches?: number;
  storedBytes?: number;
  lag?: number;
  quickCheck?: string;
  oneDrive?: boolean;
  movedFromOtherRoot?: boolean;
  quarantinedFiles?: string[];
  lastCheckpoint?: CheckpointResult;
  lastErrorCode?: string;
  maxTotalMiB?: number;
}

export interface ContextStoreDoctorReport extends ContextStoreStatusReport {
  /** Metadata coverage, not a content audit. Originals are never automatically rewritten or deleted. */
  privacyPolicy?: { rulesVersion: string; messagesWithoutRuleStamp: number; artifactPolicy: "audit-before-exposure"; originals: "preserved" };
  quickCheckNow?: "ok" | "failed" | "skipped-large" | "unknown";
  integrityCheck?: "ok" | "failed" | "not-requested" | "unknown";
  foreignKeyViolations?: number;
  sizes?: { dbBytes: number; walBytes: number; blobFiles: number; blobBytes: number };
  orphans?: { fileOnlyCount: number; fileOnlyBytes: number; tempCount: number; tempBytes: number; unreferencedCount: number; unreferencedBytes: number; missing: number; ratio: number };
  reclaimableBytes?: number;
  laggingSessions?: number;
  autoVacuum?: "incremental" | "none" | "full" | "unknown";
  /** Plan 170 §6 · §6.0 — 색인 상태(원천 수, role=tool · system 원장 행 제외). CLI 종료 뒤 남은 `pending` 이 여기 보인다. */
  index?: { chunks: number; pending: number; restricted: number; skipped: number; queued: number };
  /** Plan 170 §4 — FTS 두 벌의 `integrity-check`. 큰 색인은 `--integrity` 때만(`not-requested`), 잠김은 `busy`(리뷰 L-5). */
  ftsIntegrity?: "ok" | "failed" | "busy" | "not-requested";
  /** Plan 170 재검토 L-c — 남은 청크(퇴역 세대 · 표시 미정리 · 원천 없음 · 묵은 미게시). 저장소를 열 때 정리된다. */
  chunkLeftovers?: { retired: number; unsettled: number; sourceless: number; staleUnpublished: number };
  /** Plan 172 §4.2 — 압축 블록 상태 수와 무결성(다형 자식 존재 · 활성 겹침 · 순환). */
  blocks?: BlockIntegrity;
  /** Plan 172 §13 — 블록 모드(blocks=auto)인데 이 호스트에서 쓸 수 없는 이유(F-27 — 데스크톱 lease 미착지, 저널 꺼짐). */
  blocksDisabled?: "desktop-lease-missing" | "journal-off";
  /** Plan 173 §4.3 — 재개 스냅샷 소비 기록 수(offered · sent). */
  journalConsumptions?: { offered: number; sent: number };
  /** Plan 173 §4.3 — 최근 24시간 실패한 지표 행(작업별 수). */
  metricFailures?: Record<string, number>;
  /** Plan 173 §6.4 — blob 회수 보고: 파일만 있는 고아 · 행은 있으나 참조 없는 blob, 각각 바이트와 전체 대비 비율. */
  blobReclaim?: { fileOnlyBytes: number; fileOnlyRatio: number; unreferencedBytes: number; unreferencedRatio: number };
  /** Plan 173 §6.2 — 보존 정리(일수 · 다음 정리가 지울 계획 수). */
  retention?: { days: number; planned: number };
}

/** `/context-store status` · 데스크톱 진단의 요약. 저장소가 꺼져 있으면 열지 않는다. */
export async function buildContextStoreStatus(handle: ContextStoreHandle): Promise<ContextStoreStatusReport> {
  const availability = handle.availability();
  const report: ContextStoreStatusReport = { enabled: handle.active, availability, runtime: handle.runtimeProbe() };
  const opened = handle.active ? handle.store() : undefined;
  if (!opened) return report;
  const snapshot = opened.store.statusSnapshot();
  Object.assign(report, {
    location: snapshot.location,
    schemaVersion: snapshot.schemaVersion,
    generation: snapshot.generation,
    quickCheck: snapshot.quickCheck,
    oneDrive: snapshot.oneDrive,
    movedFromOtherRoot: opened.scope.movedFromOtherRoot,
    quarantinedFiles: snapshot.quarantinedFiles,
    maxTotalMiB: snapshot.maxTotalMiB,
    ...(snapshot.lastCheckpoint ? { lastCheckpoint: snapshot.lastCheckpoint } : {}),
    ...(snapshot.lastErrorCode ? { lastErrorCode: snapshot.lastErrorCode } : {}),
  });
  const ledger = handle.ledger();
  if (ledger) {
    try {
      const stats = await ledger.stats(opened.scope);
      report.messages = stats.messages;
      report.branches = stats.branches;
      report.storedBytes = stats.bytes;
      report.lag = stats.lag;
    } catch (error) {
      report.lastErrorCode = error instanceof ContextStoreError ? error.detailCode ?? error.code : "unknown";
    }
  }
  return report;
}

/** 전체 점검(§12). 아무것도 지우거나 고치지 않는다. */
export async function runContextStoreDoctor(handle: ContextStoreHandle, options: { integrity?: boolean; compactionBlocks?: "off" | "auto" } = {}): Promise<ContextStoreDoctorReport> {
  const report: ContextStoreDoctorReport = await buildContextStoreStatus(handle);
  // Plan 172 §13 · F-27: 블록 모드를 켰는데 이 호스트에서는 기존 압축으로 강등된다 — 조용히 꺼지지 않게 사유를 말한다.
  if (handle.active && options.compactionBlocks === "auto") {
    if (!handle.journalEnabled) report.blocksDisabled = "journal-off";
    else if (!handle.supportsRunLease) report.blocksDisabled = "desktop-lease-missing";
  }
  const opened = handle.active ? handle.store() : undefined;
  if (!opened || opened.store.availability().state !== "available") return report;
  const { store, scope } = opened;
  try {
    const db = store.handle();
    const legacy = db.prepare("SELECT COUNT(*) AS n FROM messages WHERE project_id = ? AND COALESCE(redaction_rules, '') NOT LIKE ?").get(scope.projectId, `%${SECRET_VALUE_RULES_VERSION}%`);
    report.privacyPolicy = { rulesVersion: SECRET_VALUE_RULES_VERSION, messagesWithoutRuleStamp: Number(legacy?.n ?? 0), artifactPolicy: "audit-before-exposure", originals: "preserved" };
    const size = (await store.sizes());
    report.sizes = size;
    if (size.dbBytes <= 256 * 1024 * 1024) {
      const rows = db.prepare("PRAGMA quick_check").all();
      report.quickCheckNow = rows.length === 1 && Object.values(rows[0]!)[0] === "ok" ? "ok" : "failed";
    } else {
      report.quickCheckNow = "skipped-large";
    }
    if (options.integrity) {
      const rows = db.prepare("PRAGMA integrity_check").all();
      report.integrityCheck = rows.length === 1 && Object.values(rows[0]!)[0] === "ok" ? "ok" : "failed";
    } else {
      report.integrityCheck = "not-requested";
    }
    report.foreignKeyViolations = db.prepare("PRAGMA foreign_key_check").all().length;
    const autoVacuum = Number(readPragma(db, "auto_vacuum"));
    report.autoVacuum = autoVacuum === 2 ? "incremental" : autoVacuum === 1 ? "full" : autoVacuum === 0 ? "none" : "unknown";
    const freePages = Number(readPragma(db, "freelist_count")) || 0;
    const pageSize = Number(readPragma(db, "page_size")) || 4096;
    const orphans = await store.blobs.collectGarbage({ allowDelete: false, markMissing: false });
    const total = size.dbBytes + size.walBytes + size.blobBytes;
    const orphanBytes = orphans.fileOnly.bytes + orphans.tempFiles.bytes + orphans.unreferenced.bytes;
    report.orphans = {
      fileOnlyCount: orphans.fileOnly.count,
      fileOnlyBytes: orphans.fileOnly.bytes,
      tempCount: orphans.tempFiles.count,
      tempBytes: orphans.tempFiles.bytes,
      unreferencedCount: orphans.unreferenced.count,
      unreferencedBytes: orphans.unreferenced.bytes,
      missing: orphans.missing,
      ratio: total > 0 ? Math.round((orphanBytes / total) * 1000) / 1000 : 0,
    };
    report.reclaimableBytes = orphanBytes + freePages * pageSize;
    const lagging = await store.ledgerFor(scope).laggingSessions(scope);
    report.laggingSessions = lagging.length;
    const indexer = handle.indexer();
    if (indexer) report.index = indexer.counts();
    else report.index = { ...indexCountsOf(db, scope.projectId, undefined), queued: 0 };
    try {
      report.chunkLeftovers = chunkLeftovers(db, scope.projectId);
    } catch {
      // 수를 세지 못하면 줄을 싣지 않는다.
    }
    // Plan 170 리뷰 L-5: FTS integrity-check 는 청크 수에 비례하는 동기 작업이다 — `--integrity` 를 주었거나 청크가 적을 때만 한다.
    // busy 는 "손상" 이 아니다 — `busy` 로 따로 말한다.
    const chunkCount = Number(db.prepare("SELECT COUNT(*) AS n FROM content_chunks").get()?.n ?? 0);
    if (options.integrity || chunkCount <= FTS_INTEGRITY_AUTO_MAX_CHUNKS) {
      try {
        // 갭 보고서 3.2: rank 1 — external content 색인을 청크 표와도 대조한다(그냥 integrity-check 는 색인 행이 통째로 빠진 것을 보지 못했다).
        // 리뷰 L7 실측(Windows, 부하 중): rank 1 은 plain 의 약 2배 — 2만 청크 6.2 s(plain 2.4 s), 5만 13.3 s, 10만 48.7 s. 그래서 자동(옵션 없음)은
        // `FTS_CONTENT_CHECK_AUTO_MAX_CHUNKS` 까지만 rank 1, 그 위 2만까지는 plain, `--integrity` 는 언제나 rank 1.
        const content = options.integrity || chunkCount <= FTS_CONTENT_CHECK_AUTO_MAX_CHUNKS ? ", 1" : "";
        db.exec(`INSERT INTO chunk_fts(chunk_fts${content ? ", rank" : ""}) VALUES('integrity-check'${content})`);
        db.exec(`INSERT INTO chunk_trigram(chunk_trigram${content ? ", rank" : ""}) VALUES('integrity-check'${content})`);
        report.ftsIntegrity = "ok";
      } catch (error) {
        const classified = classifySqliteError(error);
        report.ftsIntegrity = classified.code === "STORE_BUSY" ? "busy" : "failed";
      }
    } else {
      report.ftsIntegrity = "not-requested";
    }
    // Plan 172 §4.2: 블록 무결성(읽기만) — 표가 비어 있으면 모두 0.
    report.blocks = store.compressionFor(scope).integrity();
    // Plan 173 §4.3 · §6.2 · §6.4 — 저널 소비 기록 · 지표 최근 실패 · blob 회수 보고 · 보존 계획(읽기만).
    const consumption = (state: string): number => Number(db.prepare("SELECT COUNT(*) AS n FROM snapshot_consumptions WHERE project_id = ? AND state = ?").get(scope.projectId, state)?.n ?? 0);
    report.journalConsumptions = { offered: consumption("offered"), sent: consumption("sent") };
    const since = new Date(Date.now() - 86_400_000).toISOString();
    const failures: Record<string, number> = {};
    for (const row of db.prepare("SELECT operation, COUNT(*) AS n FROM metrics WHERE project_id = ? AND success = 0 AND created_at >= ? GROUP BY operation").all(scope.projectId, since)) {
      failures[String(row.operation)] = Number(row.n) || 0;
    }
    report.metricFailures = failures;
    report.blobReclaim = {
      fileOnlyBytes: orphans.fileOnly.bytes, fileOnlyRatio: total > 0 ? Math.round((orphans.fileOnly.bytes / total) * 1000) / 1000 : 0,
      unreferencedBytes: orphans.unreferenced.bytes, unreferencedRatio: total > 0 ? Math.round((orphans.unreferenced.bytes / total) * 1000) / 1000 : 0,
    };
    const plan = db.prepare("SELECT value FROM store_meta WHERE key = ?").get(`retention_plan:${scope.projectId}`);
    let planned = 0;
    try {
      const parsed = plan && typeof plan.value === "string" ? JSON.parse(plan.value) as { ids?: unknown } : undefined;
      planned = Array.isArray(parsed?.ids) ? parsed!.ids.length : 0;
    } catch {
      planned = 0;
    }
    report.retention = { days: store.retentionDays, planned };
  } catch (error) {
    const classified = error instanceof ContextStoreError ? error : classifySqliteError(error);
    report.lastErrorCode = classified.detailCode ?? classified.code;
    report.quickCheckNow ??= "unknown";
  }
  return report;
}

function availabilityLine(availability: StoreAvailability, host: ContextStoreHandle["host"]): string {
  if (availability.state === "available") {
    return `available (sqlite ${availability.sqliteVersion}, fts5${availability.trigram ? ", trigram" : ""}, node ${availability.nodeVersion} ${availability.nodeTier})`;
  }
  return `unavailable (${availability.reason}/${availability.detailCode}) - ${unavailableCause(availability.detailCode, host)}`;
}

function mib(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** `key: value` 줄 — CLI `formatDoctorReport` 와 같은 모양(값만 `localizeRuntimeMessage` 가 옮긴다). */
export function formatContextStoreStatus(report: ContextStoreStatusReport, host: ContextStoreHandle["host"]): string[] {
  const offCause = report.availability.state === "unavailable" ? unavailableCause(report.availability.detailCode, host) : "it is turned off (contextStore.enabled)";
  const lines = [`context-store: ${report.enabled ? availabilityLine(report.availability, host) : `off - ${offCause}`}`];
  if (!report.enabled) {
    lines.push(`context-store.runtime: ${availabilityLine(report.runtime, host)}`);
    return lines;
  }
  if (report.location) lines.push(`context-store.location: ${report.location}`);
  if (report.schemaVersion !== undefined) lines.push(`context-store.schema: v${report.schemaVersion}, generation ${report.generation ?? 0}`);
  if (report.messages !== undefined) lines.push(`context-store.ledger: ${report.messages} messages, ${report.branches ?? 0} branches, ${mib(report.storedBytes ?? 0)} stored, lag ${report.lag ?? 0}`);
  if (report.quickCheck) lines.push(`context-store.openCheck: ${report.quickCheck}`);
  if (report.maxTotalMiB !== undefined) lines.push(`context-store.limit: ${report.maxTotalMiB} MiB`);
  if (report.oneDrive) lines.push("context-store.warning: the store is inside a OneDrive folder - sync clients can lock or upload the database");
  if (report.movedFromOtherRoot) lines.push("context-store.warning: this store was created at another path - those records are kept read-only");
  for (const file of report.quarantinedFiles ?? []) lines.push(`context-store.quarantined: ${file}`);
  if (report.lastCheckpoint) lines.push(`context-store.walCheckpoint: busy ${report.lastCheckpoint.busy}, log ${report.lastCheckpoint.log}, checkpointed ${report.lastCheckpoint.checkpointed}`);
  if (report.lastErrorCode) lines.push(`context-store.lastError: ${report.lastErrorCode}`);
  return lines;
}

/**
 * `doctor --rebuild-fts`(Plan 168 §12 — 갭 보고서 3.2): 두 FTS(unicode61 · trigram — external content)를 청크 표(`content_chunks`)에서 다시 만든다.
 * 쓰기다 — 명시 명령으로만, 데스크톱은 호출자가 거절한다. 청크 표는 원천이므로 손실이 없다(FTS 는 그 사본의 색인일 뿐). `BEGIN IMMEDIATE` 한 번 안에서
 * 둘 다 다시 만들고(청크 수에 비례 — 큰 저장소는 그동안 쓰기를 기다리게 한다) 끝나면 `integrity-check` 로 확인한다. 결과는 수 · 코드만(원문 없음).
 */
export async function rebuildContextStoreFts(handle: ContextStoreHandle, options: { confirmed?: boolean } = {}): Promise<{ ok: true; chunks: number; integrity: "ok" | "failed"; elapsedMs: number } | { ok: false; detailCode: string; chunks?: number }> {
  const opened = handle.active ? handle.store() : undefined;
  if (!opened || opened.store.availability().state !== "available") return { ok: false, detailCode: "unavailable" };
  if (opened.store.readOnly) return { ok: false, detailCode: "read-only" };
  try {
    const db = opened.store.handle();
    const total = Number(db.prepare("SELECT COUNT(*) AS n FROM content_chunks").get()?.n ?? 0);
    if (total > FTS_REBUILD_CONFIRM_CHUNKS && !options.confirmed) return { ok: false, detailCode: "confirm-large", chunks: total };
    const started = Date.now();
    const chunks = await withStoreRetry(() => withImmediateTransaction(db, () => {
      db.exec("INSERT INTO chunk_fts(chunk_fts) VALUES('rebuild')");
      db.exec("INSERT INTO chunk_trigram(chunk_trigram) VALUES('rebuild')");
      return Number(db.prepare("SELECT COUNT(*) AS n FROM content_chunks").get()?.n ?? 0);
    }));
    let integrity: "ok" | "failed" = "ok";
    try {
      db.exec("INSERT INTO chunk_fts(chunk_fts, rank) VALUES('integrity-check', 1)");
      db.exec("INSERT INTO chunk_trigram(chunk_trigram, rank) VALUES('integrity-check', 1)");
    } catch {
      integrity = "failed";
    }
    return { ok: true, chunks, integrity, elapsedMs: Date.now() - started };
  } catch (error) {
    return { ok: false, detailCode: error instanceof ContextStoreError ? error.detailCode ?? error.code : classifySqliteError(error).code };
  }
}

export function formatContextStoreDoctor(report: ContextStoreDoctorReport, host: ContextStoreHandle["host"]): string[] {
  const lines = formatContextStoreStatus(report, host);
  if (report.privacyPolicy) lines.push(`context-store.privacy: ${report.privacyPolicy.rulesVersion}, ${report.privacyPolicy.messagesWithoutRuleStamp} messages without a recorded masking stamp (includes unchanged safe text); artifacts audited before exposure, originals preserved (metadata coverage, not a full audit)`);
  if (report.blocksDisabled) lines.push(`context-store.blocks-disabled: ${report.blocksDisabled}`);
  if (!report.enabled || report.availability.state !== "available") return lines;
  if (report.blocks) {
    const counts = report.blocks.counts;
    lines.push(`context-store.blocks: active ${counts.active} (memory ${report.blocks.memoryActive}), pending ${counts.pending}, superseded ${counts.superseded}, rejected ${counts.rejected}, orphaned ${counts.orphaned}`);
    // G-11: 작업 뷰 밖으로 나갔으나 어느 활성 블록에도 닿지 않는 원본(블록을 쓴 세션) — 0 이 아니면 다음 블록 압축이 거둔다.
    lines.push(`context-store.blockIntegrity: missing children ${report.blocks.missingChildren}, overlaps ${report.blocks.overlaps}, cycles ${report.blocks.cycles}, unattributed originals ${report.blocks.unattributed}`);
  }
  if (report.sizes) lines.push(`context-store.size: db ${mib(report.sizes.dbBytes)}, wal ${mib(report.sizes.walBytes)}, blobs ${report.sizes.blobFiles} files ${mib(report.sizes.blobBytes)}`);
  if (report.quickCheckNow) lines.push(`context-store.quickCheck: ${report.quickCheckNow}`);
  if (report.integrityCheck) lines.push(`context-store.integrityCheck: ${report.integrityCheck}`);
  if (report.foreignKeyViolations !== undefined) lines.push(`context-store.foreignKeyCheck: ${report.foreignKeyViolations} violations`);
  if (report.orphans) {
    lines.push(`context-store.orphans: ${report.orphans.fileOnlyCount} file-only (${mib(report.orphans.fileOnlyBytes)}), ${report.orphans.tempCount} temp (${mib(report.orphans.tempBytes)}), ${report.orphans.unreferencedCount} unreferenced (${mib(report.orphans.unreferencedBytes)}), ${report.orphans.missing} missing, ratio ${report.orphans.ratio} (dry-run)`);
  }
  if (report.reclaimableBytes !== undefined) lines.push(`context-store.reclaimable: ${mib(report.reclaimableBytes)}`);
  if (report.autoVacuum && report.autoVacuum !== "incremental") lines.push("context-store.vacuum: this database was not created with incremental auto-vacuum - a full VACUUM runs only on an explicit command");
  if (report.laggingSessions !== undefined) lines.push(`context-store.laggingSessions: ${report.laggingSessions}`);
  if (report.index) lines.push(`context-store.index: ${report.index.chunks} chunks, pending ${report.index.pending}, restricted ${report.index.restricted}, skipped ${report.index.skipped}, queued ${report.index.queued}`);
  if (report.ftsIntegrity) lines.push(`context-store.ftsIntegrity: ${report.ftsIntegrity}`);
  const leftovers = report.chunkLeftovers;
  if (leftovers && leftovers.retired + leftovers.unsettled + leftovers.sourceless + leftovers.staleUnpublished > 0) {
    lines.push(`context-store.chunkLeftovers: retired ${leftovers.retired}, unsettled ${leftovers.unsettled}, without source ${leftovers.sourceless}, stale unpublished ${leftovers.staleUnpublished} (cleaned when the store is next opened)`);
  }
  if (report.blobReclaim) {
    lines.push(`context-store.blobReclaim: file-only ${mib(report.blobReclaim.fileOnlyBytes)} (${report.blobReclaim.fileOnlyRatio}), unreferenced ${mib(report.blobReclaim.unreferencedBytes)} (${report.blobReclaim.unreferencedRatio}) - removed by idle cleanup after a grace period; /context-store purge --unreferenced for tool outputs`);
  }
  if (report.retention) lines.push(`context-store.retention: ${report.retention.days === 0 ? "keep forever" : `${report.retention.days} days`} for unreferenced tool outputs, ${report.retention.planned} planned for the next cleanup`);
  if (report.journalConsumptions) lines.push(`context-store.journalConsumptions: offered ${report.journalConsumptions.offered}, sent ${report.journalConsumptions.sent}`);
  if (report.metricFailures) {
    const entries = Object.entries(report.metricFailures);
    lines.push(`context-store.metricFailures: ${entries.length === 0 ? "none in the last 24 hours" : entries.map(([operation, count]) => `${operation} ${count}`).join(", ")}`);
  }
  lines.push("context-store.attachments: image bytes are not kept in the store; images are restorable only while their attachment files exist");
  return lines;
}
