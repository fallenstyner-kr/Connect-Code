/**
 * 데이터 정리(purge) · 보존 — Plan 173 §6.
 *
 * - **dry-run 이 기본이다.** `planPurge` 는 읽기만 하고 계획(계획 ID · 스키마 판 · 저장소 세대 · 대상 수 · 바이트 · 예시 ID 10개 · 영향받는 블록 수 ·
 *   포함/제외 고지)을 돌려준다. `executePurge` 는 dry-run 이 낸 계획 ID 를 **반드시** 받아(없으면 `plan-required`), 다시 계산한 계획 ID 가 같을 때만 지우고, **지우기 직전
 *   트랜잭션마다 참조를 다시 본다** — 그 사이 새 블록 · 작업 뷰 · 저널 · 백업 pin 이 참조하게 된 아티팩트는 건너뛰고 수를 보고한다.
 * - **원천 행과 그 파생 행은 같은 트랜잭션에서 지운다**(FK 가 없는 다형 참조라 연쇄 삭제에 기대지 않는다, 172 §19.6 · 166 §15): 원천(메시지 ·
 *   아티팩트 · 이벤트 · 블록)마다 `content_chunks`(같은 `source_type` · `source_id`) · `chunk_publications` · `recall_deliveries`, 아티팩트는
 *   `artifact_line_index`, 블록은 `compression_children`. 큰 대상은 원천 200개 단위의 트랜잭션으로 나눈다(중간에 멈춰도 남은 행이 서로 맞다 —
 *   다시 실행하면 이어서 끝낸다).
 * - **blob 파일은 여기서 지우지 않는다.** 행이 사라진 blob 은 다음 유휴 정리(`runMaintenance` → 유예 10분 · 첫 계산은 계획만)가 지운다. 다른
 *   프로젝트(공유 `contextStore.directory` DB)나 백업이 참조하는 blob 은 그 정리가 지우지 않는다.
 * - **`--all`**: 기본 위치 DB 면 다른 살아 있는 writer 가 없을 때만 연결을 닫고 DB · WAL · SHM · `blobs/` 를 지운다(`backups/` 는 남기고 그렇다고
 *   말한다). 명시 위치(다중 프로젝트) DB 는 **이 `project_id` 의 행만** 지운다 — DB 파일과 다른 프로젝트가 참조하는 blob 은 남는다.
 * - 보존(§6.2): 어디서도 참조하지 않는 도구 출력 아티팩트가 `retentionDays` 를 넘으면 첫 계산은 계획(`store_meta.retention_plan`)만 남기고 다음
 *   계산 중 계획 시각에서 유예(`RETENTION_GRACE_MS`, 하루)가 지난 것에서 그 계획의 것만 지운다(그 사이 참조가 생기면 건너뛴다). `retentionDays` 0 은
 *   계획 행도 지운다 — 다시 켜면 처음부터 계획만(M3). 대화 메시지 · 블록 · 저널은 자동 정리하지 않는다(INV-01).
 * - purge 는 OS 차원의 안전 소거가 아니다 — 백업 · 하드링크 · WAL · 사용자 세션 JSON · 첨부 · 다른 사본은 남는다(계획의 `notIncluded`).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 결과는 수 · 코드(`PurgeResult`)로 호출자(`/context-store purge`)에게 가고, 마지막 정리 요약(종류 · 수 · 시각)을
 * `store_meta.last_purge` 에 남긴다(`--all` 의 파일 삭제는 DB 가 없어지므로 남기지 않고 명령 결과로만). 본문 · 경로 · 질의는 싣지 않는다.
 */
import { createHash } from "node:crypto";
import { existsSync, readdirSync, rmSync, unlinkSync } from "node:fs";
import * as path from "node:path";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { pruneContextMetrics } from "./ContextMetrics.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, type SqliteHandle } from "./SqliteDriver.js";
import { CONTEXT_STORE_DB_FILE } from "./types.js";

export type PurgeSelector =
  | { kind: "session"; sessionId: string }
  | { kind: "artifacts-older-than"; days: number }
  | { kind: "unreferenced" }
  | { kind: "all" };

export interface PurgePlan {
  planId: string;
  selector: PurgeSelector;
  schemaVersion: number;
  generation: number;
  /** 명시 위치(`contextStore.directory`) — 여러 프로젝트가 같은 DB 를 쓴다. 이때 `--all` 은 이 프로젝트 행만 지운다. */
  sharedDatabase: boolean;
  /** `--all` 이 DB 파일 · blob 폴더를 지우는가(기본 위치일 때만). */
  deletesFiles: boolean;
  sessions: number;
  messages: { count: number; bytes: number };
  artifacts: { count: number; bytes: number; examples: string[] };
  events: number;
  blocks: number;
  /** 지우는 원장 메시지를 자식으로 둔 블록 중 이 정리가 지우지 않는 것 — 복원 불가가 된다(INV-02, 172 §19.6). */
  unrestorableBlocks: number;
  chunks: number;
  /** 참조 중이라 대상에서 뺀 아티팩트(작업 뷰 · 블록 · 저널 · 백업 pin). */
  excludedReferenced: number;
  notIncluded: string[];
}

export interface PurgeResult {
  ok: true;
  planId: string;
  deleted: { sessions: number; messages: number; artifacts: number; events: number; blocks: number; chunks: number };
  /** 계획 뒤 참조가 생겨 건너뛴 아티팩트. */
  skippedReferenced: number;
  filesDeleted: boolean;
  backupsKept: boolean;
}

export type PurgeRefusal = { ok: false; code: "plan-required" | "plan-changed" | "writer-alive" | "read-only" | "invalid-selector" | "store-error"; plan?: PurgePlan };

const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;
const BATCH = 200;
const EXAMPLES = 10;
const NOT_INCLUDED = Object.freeze([
  "backups (backups/ — kept; delete them yourself if you no longer need them)",
  "session files and image attachments under .connect-code/",
  "the write-ahead log and file-system copies until the next checkpoint (purge is not a secure erase)",
]);

function chunked<T>(items: readonly T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += size) out.push(items.slice(i, i + size));
  return out;
}

function placeholders(count: number): string {
  return Array.from({ length: count }, () => "?").join(",");
}

/**
 * 이 아티팩트를 무엇이 참조하는가 — 작업 뷰(그 tool 메시지가 원장에서 `live`), 살아 있는 블록(`pending` · `active` · `superseded` 가 그 tool 메시지를
 * 자식으로 둠), 저널(이벤트의 `source_artifacts`), 진행 중 백업(blob pin). 폴더 색인 원천(세션 없는 파일 행)은 도구 출력이 아니라 대상이 아니다.
 */
function referencedArtifactIds(db: SqliteHandle, projectId: string, ids: readonly string[], pins: ReadonlySet<string>): Set<string> {
  const referenced = new Set<string>();
  for (const group of chunked(ids, BATCH)) {
    const rows = db.prepare(`SELECT artifact_id, session_id, tool_call_id, blob_sha256 FROM artifacts WHERE project_id = ? AND artifact_id IN (${placeholders(group.length)})`).all(projectId, ...group);
    for (const row of rows) {
      const id = String(row.artifact_id);
      if (typeof row.blob_sha256 === "string" && pins.has(row.blob_sha256)) {
        referenced.add(id);
        continue;
      }
      if (typeof row.session_id === "string" && typeof row.tool_call_id === "string") {
        const live = db.prepare("SELECT 1 AS present FROM messages WHERE project_id = ? AND session_id = ? AND tool_call_id = ? AND view_state = 'live' LIMIT 1").get(projectId, row.session_id, row.tool_call_id);
        if (live) {
          referenced.add(id);
          continue;
        }
        const inBlock = db.prepare(
          "SELECT 1 AS present FROM messages AS m JOIN compression_children AS c ON c.project_id = m.project_id AND c.child_type = 'message' AND c.child_id = m.message_id "
          + "JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id "
          + "WHERE m.project_id = ? AND m.session_id = ? AND m.tool_call_id = ? AND b.status IN ('pending','active','superseded') LIMIT 1",
        ).get(projectId, row.session_id, row.tool_call_id);
        if (inBlock) {
          referenced.add(id);
          continue;
        }
      }
      const inJournal = db.prepare("SELECT 1 AS present FROM session_events WHERE project_id = ? AND source_artifacts LIKE ? LIMIT 1").get(projectId, `%"${id}"%`);
      if (inJournal) referenced.add(id);
    }
  }
  return referenced;
}

/** 도구 출력 아티팩트 후보(세션 있는 행 — 폴더 색인 원천 제외). `olderThan` 이면 그보다 먼저 만든 것만. */
function artifactCandidates(db: SqliteHandle, projectId: string, olderThan?: string): Array<{ id: string; bytes: number }> {
  const rows = olderThan
    ? db.prepare("SELECT artifact_id, byte_length FROM artifacts WHERE project_id = ? AND session_id IS NOT NULL AND created_at < ? ORDER BY created_at, artifact_id").all(projectId, olderThan)
    : db.prepare("SELECT artifact_id, byte_length FROM artifacts WHERE project_id = ? AND session_id IS NOT NULL ORDER BY created_at, artifact_id").all(projectId);
  return rows.map((row) => ({ id: String(row.artifact_id), bytes: Number(row.byte_length) || 0 }));
}

function selectorKey(selector: PurgeSelector): string {
  switch (selector.kind) {
    case "session": return `session:${selector.sessionId}`;
    case "artifacts-older-than": return `older:${selector.days}`;
    default: return selector.kind;
  }
}

function validSelector(selector: PurgeSelector): boolean {
  if (selector.kind === "session") return /^[A-Za-z0-9_.:-]{1,128}$/.test(selector.sessionId);
  if (selector.kind === "artifacts-older-than") return Number.isInteger(selector.days) && selector.days >= 0 && selector.days <= 36_500;
  return selector.kind === "unreferenced" || selector.kind === "all";
}

interface Targets {
  sessions: string[];
  artifacts: Array<{ id: string; bytes: number }>;
  excludedReferenced: number;
}

function targetsOf(store: ContextStore, scope: ProjectScope, selector: PurgeSelector, now: Date): Targets {
  const db = store.handle();
  const projectId = scope.projectId;
  if (selector.kind === "session") {
    const exists = db.prepare("SELECT 1 AS present FROM sessions WHERE project_id = ? AND session_id = ?").get(projectId, selector.sessionId);
    const artifacts = db.prepare("SELECT artifact_id, byte_length FROM artifacts WHERE project_id = ? AND session_id = ?").all(projectId, selector.sessionId)
      .map((row) => ({ id: String(row.artifact_id), bytes: Number(row.byte_length) || 0 }));
    return { sessions: exists ? [selector.sessionId] : [], artifacts, excludedReferenced: 0 };
  }
  if (selector.kind === "all") {
    const sessions = db.prepare("SELECT session_id FROM sessions WHERE project_id = ? ORDER BY session_id").all(projectId).map((row) => String(row.session_id));
    const artifacts = db.prepare("SELECT artifact_id, byte_length FROM artifacts WHERE project_id = ?").all(projectId).map((row) => ({ id: String(row.artifact_id), bytes: Number(row.byte_length) || 0 }));
    return { sessions, artifacts, excludedReferenced: 0 };
  }
  const olderThan = selector.kind === "artifacts-older-than" ? new Date(now.getTime() - selector.days * 86_400_000).toISOString() : undefined;
  const candidates = artifactCandidates(db, projectId, olderThan);
  const referenced = referencedArtifactIds(db, projectId, candidates.map((item) => item.id), store.pins);
  return { sessions: [], artifacts: candidates.filter((item) => !referenced.has(item.id)), excludedReferenced: referenced.size };
}

/** dry-run(§6.1) — 읽기만 한다. */
export function planPurge(store: ContextStore, scope: ProjectScope, selector: PurgeSelector, now: Date = new Date()): PurgePlan | PurgeRefusal {
  if (!validSelector(selector)) return { ok: false, code: "invalid-selector" };
  try {
    const db = store.handle();
    const projectId = scope.projectId;
    const targets = targetsOf(store, scope, selector, now);
    const sessionList = targets.sessions;
    const countIn = (table: string, extra = ""): number => {
      if (sessionList.length === 0) return 0;
      let total = 0;
      for (const group of chunked(sessionList, BATCH)) total += Number(db.prepare(`SELECT COUNT(*) AS n FROM ${table} WHERE project_id = ? AND session_id IN (${placeholders(group.length)})${extra}`).get(projectId, ...group)?.n ?? 0);
      return total;
    };
    let messageBytes = 0;
    for (const group of chunked(sessionList, BATCH)) messageBytes += Number(db.prepare(`SELECT COALESCE(SUM(byte_length), 0) AS n FROM messages WHERE project_id = ? AND session_id IN (${placeholders(group.length)})`).get(projectId, ...group)?.n ?? 0);
    let chunks = 0;
    for (const group of chunked(targets.artifacts.map((item) => item.id), BATCH)) {
      chunks += Number(db.prepare(`SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ? AND source_type = 'artifact' AND source_id IN (${placeholders(group.length)})`).get(projectId, ...group)?.n ?? 0);
    }
    chunks += countIn("content_chunks", " AND source_type IN ('message','event','block')");
    const schemaRow = db.prepare("SELECT COALESCE(MAX(version), 0) AS v FROM schema_migrations").get();
    const base = {
      selector,
      schemaVersion: Number(schemaRow?.v ?? 0),
      generation: store.generation,
      sharedDatabase: store.explicitDirectory,
      deletesFiles: selector.kind === "all" && !store.explicitDirectory,
      sessions: sessionList.length,
      messages: { count: countIn("messages"), bytes: messageBytes },
      artifacts: { count: targets.artifacts.length, bytes: targets.artifacts.reduce((sum, item) => sum + item.bytes, 0), examples: targets.artifacts.slice(0, EXAMPLES).map((item) => item.id) },
      events: countIn("session_events"),
      blocks: countIn("compression_blocks"),
      // 이 정리의 선택자는 메시지를 세션 단위로만 지우고 그 세션의 블록도 함께 지운다 — 남아서 복원 불가가 되는 블록은 없다(계산은 둔다: 지우는
      // 메시지를 자식으로 둔 다른 세션의 블록).
      unrestorableBlocks: unrestorableBlocksOf(db, projectId, sessionList),
      chunks,
      excludedReferenced: targets.excludedReferenced,
      notIncluded: [...NOT_INCLUDED],
    };
    const planId = createHash("sha256").update(JSON.stringify({
      ...base, sessionsList: sessionList, artifactIds: targets.artifacts.map((item) => item.id), selector: selectorKey(selector),
    })).digest("hex").slice(0, 16);
    return { planId, ...base };
  } catch {
    return { ok: false, code: "store-error" };
  }
}

function unrestorableBlocksOf(db: SqliteHandle, projectId: string, sessions: readonly string[]): number {
  if (sessions.length === 0) return 0;
  let total = 0;
  for (const group of chunked(sessions, BATCH)) {
    total += Number(db.prepare(
      "SELECT COUNT(DISTINCT b.block_id) AS n FROM compression_children AS c JOIN messages AS m ON m.project_id = c.project_id AND m.message_id = c.child_id "
      + "JOIN compression_blocks AS b ON b.project_id = c.project_id AND b.block_id = c.block_id "
      + `WHERE c.project_id = ? AND c.child_type = 'message' AND m.session_id IN (${placeholders(group.length)}) AND b.session_id NOT IN (${placeholders(group.length)}) AND b.status IN ('pending','active','superseded')`,
    ).get(projectId, ...group, ...group)?.n ?? 0);
  }
  return total;
}

/** 원천 하나의 파생 행 — 같은 트랜잭션에서(FK 없음). */
function deleteDerived(db: SqliteHandle, projectId: string, sourceType: "artifact" | "message" | "event" | "block", ids: readonly string[]): number {
  if (ids.length === 0) return 0;
  const list = placeholders(ids.length);
  const chunks = Number(db.prepare(`DELETE FROM content_chunks WHERE project_id = ? AND source_type = ? AND source_id IN (${list})`).run(projectId, sourceType, ...ids).changes) || 0;
  db.prepare(`DELETE FROM chunk_publications WHERE project_id = ? AND source_type = ? AND source_id IN (${list})`).run(projectId, sourceType, ...ids);
  db.prepare(`DELETE FROM recall_deliveries WHERE project_id = ? AND source_type = ? AND source_id IN (${list})`).run(projectId, sourceType, ...ids);
  if (sourceType === "artifact") db.prepare(`DELETE FROM artifact_line_index WHERE project_id = ? AND artifact_id IN (${list})`).run(projectId, ...ids);
  if (sourceType === "block") db.prepare(`DELETE FROM compression_children WHERE project_id = ? AND block_id IN (${list})`).run(projectId, ...ids);
  return chunks;
}

function idsOf(db: SqliteHandle, sql: string, ...params: Array<string | number>): string[] {
  return db.prepare(sql).all(...params).map((row) => String(Object.values(row)[0]));
}

/**
 * 계획을 실행한다. dry-run 이 낸 `expectedPlanId` 가 **반드시** 있어야 한다 — 없으면 `plan-required` 와 지금 계획(Plan 173 리뷰: `--yes` 만으로 계획 대조 없이 지우던 길을 닫는다). 다시 계산한 계획 ID 가 다르면(dry-run 뒤 대상이 바뀌었으면) `plan-changed` 와 새 계획.
 * 읽기 전용 저장소는 거절한다.
 */
export async function executePurge(store: ContextStore, scope: ProjectScope, selector: PurgeSelector, options: { expectedPlanId?: string; now?: Date; otherWriterAlive?: () => boolean } = {}): Promise<PurgeResult | PurgeRefusal> {
  if (store.readOnly) return { ok: false, code: "read-only" };
  const plan = planPurge(store, scope, selector, options.now ?? new Date());
  if ("ok" in plan) return plan;
  if (!options.expectedPlanId) return { ok: false, code: "plan-required", plan };
  if (options.expectedPlanId !== plan.planId) return { ok: false, code: "plan-changed", plan };
  if (plan.deletesFiles && (options.otherWriterAlive?.() ?? false)) return { ok: false, code: "writer-alive", plan };
  const db = store.handle();
  const projectId = scope.projectId;
  const deleted = { sessions: 0, messages: 0, artifacts: 0, events: 0, blocks: 0, chunks: 0 };
  let skippedReferenced = 0;
  const transact = (fn: () => void): void => {
    withImmediateTransaction(db, fn, SHORT_BEGIN_WAIT);
    store.noteWrites(1);
  };
  try {
    const targets = targetsOf(store, scope, selector, options.now ?? new Date());
    const sessionScoped = selector.kind === "session" || selector.kind === "all";
    // 아티팩트 — 세션 단위가 아니면 지우기 직전 트랜잭션에서 참조를 다시 본다(§6.3).
    for (const group of chunked(targets.artifacts.map((item) => item.id), BATCH)) {
      transact(() => {
        const stillReferenced = sessionScoped ? new Set<string>() : referencedArtifactIds(db, projectId, group, store.pins);
        const ids = group.filter((id) => !stillReferenced.has(id));
        skippedReferenced += group.length - ids.length;
        if (ids.length === 0) return;
        deleted.chunks += deleteDerived(db, projectId, "artifact", ids);
        deleted.artifacts += Number(db.prepare(`DELETE FROM artifacts WHERE project_id = ? AND artifact_id IN (${placeholders(ids.length)})`).run(projectId, ...ids).changes) || 0;
      });
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    for (const sessionId of targets.sessions) {
      // 블록(자식 · 청크 · 게시 함께) → 체크포인트 소비 · 체크포인트 → 이벤트 → 메시지 → 브랜치 · 지표 · 회상 · 세션 순(FK).
      for (const group of chunked(idsOf(db, "SELECT block_id FROM compression_blocks WHERE project_id = ? AND session_id = ?", projectId, sessionId), BATCH)) {
        transact(() => {
          deleted.chunks += deleteDerived(db, projectId, "block", group);
          deleted.blocks += Number(db.prepare(`DELETE FROM compression_blocks WHERE project_id = ? AND block_id IN (${placeholders(group.length)})`).run(projectId, ...group).changes) || 0;
        });
      }
      transact(() => {
        db.prepare("DELETE FROM snapshot_consumptions WHERE project_id = ? AND session_id = ?").run(projectId, sessionId);
        db.prepare("DELETE FROM snapshot_consumptions WHERE project_id = ? AND checkpoint_id IN (SELECT checkpoint_id FROM checkpoints WHERE project_id = ? AND session_id = ?)").run(projectId, projectId, sessionId);
        db.prepare("DELETE FROM checkpoints WHERE project_id = ? AND session_id = ?").run(projectId, sessionId);
      });
      for (const group of chunked(idsOf(db, "SELECT event_id FROM session_events WHERE project_id = ? AND session_id = ?", projectId, sessionId), BATCH)) {
        transact(() => {
          deleted.chunks += deleteDerived(db, projectId, "event", group);
          deleted.events += Number(db.prepare(`DELETE FROM session_events WHERE project_id = ? AND event_id IN (${placeholders(group.length)})`).run(projectId, ...group).changes) || 0;
        });
        await new Promise<void>((resolve) => setImmediate(resolve));
      }
      for (const group of chunked(idsOf(db, "SELECT message_id FROM messages WHERE project_id = ? AND session_id = ?", projectId, sessionId), BATCH)) {
        transact(() => {
          deleted.chunks += deleteDerived(db, projectId, "message", group);
          deleted.messages += Number(db.prepare(`DELETE FROM messages WHERE project_id = ? AND message_id IN (${placeholders(group.length)})`).run(projectId, ...group).changes) || 0;
        });
        await new Promise<void>((resolve) => setImmediate(resolve));
      }
      transact(() => {
        db.prepare("DELETE FROM recall_deliveries WHERE project_id = ? AND session_id = ?").run(projectId, sessionId);
        db.prepare("DELETE FROM metrics WHERE project_id = ? AND session_id = ?").run(projectId, sessionId);
        db.prepare("DELETE FROM client_runs WHERE project_id = ? AND last_session_id = ?").run(projectId, sessionId);
        db.prepare("DELETE FROM branches WHERE project_id = ? AND session_id = ?").run(projectId, sessionId);
        deleted.sessions += Number(db.prepare("DELETE FROM sessions WHERE project_id = ? AND session_id = ?").run(projectId, sessionId).changes) || 0;
      });
    }
    if (selector.kind === "all") {
      // 세션 밖 행(폴더 색인 원천의 청크는 아티팩트와 함께 이미 지웠다) — 이 프로젝트의 지표 · 남은 청크.
      transact(() => {
        db.prepare("DELETE FROM metrics WHERE project_id = ?").run(projectId);
        deleted.chunks += Number(db.prepare("DELETE FROM content_chunks WHERE project_id = ?").run(projectId).changes) || 0;
        db.prepare("DELETE FROM chunk_publications WHERE project_id = ?").run(projectId);
      });
    }
  } catch {
    return { ok: false, code: "store-error", plan };
  }
  let filesDeleted = false;
  if (plan.deletesFiles) {
    filesDeleted = deleteStoreFiles(store);
  } else {
    try {
      transact(() => {
        db.prepare("INSERT INTO store_meta(key, value) VALUES ('last_purge', ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
          .run(JSON.stringify({ at: store.now(), kind: selector.kind, planId: plan.planId, ...deleted, skippedReferenced }));
      });
    } catch {
      // 요약 기록 실패는 정리 결과를 바꾸지 않는다.
    }
  }
  return { ok: true, planId: plan.planId, deleted, skippedReferenced, filesDeleted, backupsKept: existsSync(path.join(store.dir, "backups")) };
}

/** `--all`(기본 위치) — 연결을 닫고 DB · WAL · SHM · blobs 를 지운다. `backups/` 는 남긴다. 링크는 따라가지 않는다(`rmSync` 는 링크 자체만). */
function deleteStoreFiles(store: ContextStore): boolean {
  store.closeNow();
  try {
    for (const suffix of ["", "-wal", "-shm", "-journal"]) {
      const file = path.join(store.dir, `${CONTEXT_STORE_DB_FILE}${suffix}`);
      if (existsSync(file)) unlinkSync(file);
    }
    const blobs = path.join(store.dir, "blobs");
    if (existsSync(blobs)) rmSync(blobs, { recursive: true, force: true });
    for (const entry of readdirSync(store.dir, { withFileTypes: true })) {
      if (!/^open\.\d+$/.test(entry.name)) continue;
      try { unlinkSync(path.join(store.dir, entry.name)); } catch { /* 다른 프로세스가 지웠다 */ }
    }
    return true;
  } catch {
    return false;
  }
}

// ── 보존(§6.2) ───────────────────────────────────────────────────────────────

export interface RetentionReport {
  planned: number;
  deleted: number;
  skippedReferenced: number;
  dryRun: boolean;
}

/**
 * Plan 173 M3: 계획을 세운 뒤 삭제까지 두는 최소 유예. §6.2 는 "실행 로그 · 첨부 정리와 같은 규칙: 첫 실행은 계획만, 다음부터 삭제" 인데 그 둘의
 * "다음" 은 다음 세션이다. 보존 정리는 유휴 정비(세션 안에서도 여러 번)에서 돌아 "다음 계산" 이 몇 초 뒤일 수 있었다 — 시간으로 그 간격을 보장한다.
 * 하루: 보존 기간(기본 60일)을 바꾼 사용자가 결과를 보고 되돌릴 여유. 정비 주기와 무관하게 계획 시각(`at`)에서 잰다.
 * 유예는 **벽시계** 기준이다(`now` 와 계획의 ISO 시각) — 시계가 앞으로 크게 튀면 그만큼 일찍 지우고, 뒤로 가면 늦게 지운다(앞당겨 지우는 쪽만 위험).
 */
export const RETENTION_GRACE_MS = 24 * 60 * 60 * 1000;

/**
 * 보존 정리 한 번 — 참조 없는 도구 출력 아티팩트 중 `retentionDays` 를 넘은 것. 첫 계산은 계획만 남기고(삭제 0), 계획 시각에서 {@link RETENTION_GRACE_MS}
 * 가 지난 뒤의 계산에서 그 계획의 것만 지운다(유예 안이면 계획을 그대로 두고 아무것도 지우지 않는다 — 다시 쓰면 `at` 이 밀려 영원히 지우지 않는다).
 * `retentionDays` 0 이면 지우지 않고(무기한) **남은 계획 행도 지운다** — 다시 켜면 첫 계산은 계획만, 유예가 처음부터 돈다(M3). 계획을 세운 때와
 * `retentionDays` 가 다르면(설정 변경) 그 계획을 버리고 새로 계획만 세운다. 계획 시각 · 기간이 없거나 읽을 수 없는 계획(이전 판)도 같다.
 */
export async function runRetention(store: ContextStore, scope: ProjectScope, retentionDays: number, now: Date = new Date()): Promise<RetentionReport> {
  const report: RetentionReport = { planned: 0, deleted: 0, skippedReferenced: 0, dryRun: true };
  if (store.readOnly) return report;
  // 지표 보존(§6.2, 90일 내부 상수)도 이 범위의 행만 — 보존 기간 설정과 무관하게 돈다.
  pruneContextMetrics(store, scope, now);
  if (!Number.isFinite(retentionDays)) return report;
  const db = store.handle();
  const key = `retention_plan:${scope.projectId}`;
  const previousRow = db.prepare("SELECT value FROM store_meta WHERE key = ?").get(key);
  if (retentionDays <= 0) {
    if (previousRow) {
      withImmediateTransaction(db, () => { db.prepare("DELETE FROM store_meta WHERE key = ?").run(key); }, SHORT_BEGIN_WAIT);
      store.noteWrites(1);
    }
    return report;
  }
  let previous: string[] = [];
  let plannedAtMs = Number.NaN;
  let plannedDays: unknown;
  try {
    const parsed = previousRow && typeof previousRow.value === "string" ? JSON.parse(previousRow.value) as { ids?: unknown; at?: unknown; retentionDays?: unknown } : undefined;
    previous = Array.isArray(parsed?.ids) ? parsed!.ids.filter((id): id is string => typeof id === "string") : [];
    plannedAtMs = typeof parsed?.at === "string" ? Date.parse(parsed.at) : Number.NaN;
    plannedDays = parsed?.retentionDays;
  } catch {
    previous = [];
  }
  // 따를 수 있는 계획: 같은 보존 기간으로, 읽을 수 있는 시각에 세운 것. 아니면 없는 것으로 친다(첫 계산 — 계획만).
  const usablePlan = Boolean(previousRow) && plannedDays === retentionDays && Number.isFinite(plannedAtMs);
  if (usablePlan && now.getTime() - plannedAtMs < RETENTION_GRACE_MS) {
    report.planned = previous.length;
    return report;
  }
  const targets = targetsOf(store, scope, { kind: "artifacts-older-than", days: retentionDays }, now);
  const current = new Set(targets.artifacts.map((item) => item.id));
  if (usablePlan) {
    report.dryRun = false;
    const due = previous.filter((id) => current.has(id));
    for (const group of chunked(due, BATCH)) {
      withImmediateTransaction(db, () => {
        const stillReferenced = referencedArtifactIds(db, scope.projectId, group, store.pins);
        const ids = group.filter((id) => !stillReferenced.has(id));
        report.skippedReferenced += group.length - ids.length;
        if (ids.length === 0) return;
        deleteDerived(db, scope.projectId, "artifact", ids);
        report.deleted += Number(db.prepare(`DELETE FROM artifacts WHERE project_id = ? AND artifact_id IN (${placeholders(ids.length)})`).run(scope.projectId, ...ids).changes) || 0;
      }, SHORT_BEGIN_WAIT);
      store.noteWrites(1);
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
  }
  // 이번에 기한이 된 것(직전 계획에 있던 것)은 지웠거나 참조돼 건너뛰었다 — 다음 계획은 새로 기한을 넘은 것만(첫 계산이면 전부).
  const previousSet = new Set(previous);
  const next = [...current].filter((id) => !usablePlan || !previousSet.has(id)).slice(0, 10_000);
  report.planned = next.length;
  withImmediateTransaction(db, () => {
    // `at` 은 이 계산의 시각(`now`) — 유예를 같은 시계로 잰다.
    db.prepare("INSERT INTO store_meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value").run(key, JSON.stringify({ at: now.toISOString(), retentionDays, ids: next }));
  }, SHORT_BEGIN_WAIT);
  store.noteWrites(1);
  return report;
}
