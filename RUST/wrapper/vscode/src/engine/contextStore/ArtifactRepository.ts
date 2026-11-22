/**
 * 아티팩트 행 — Plan 169 §7(스키마 v2) 위의 CRUD.
 *
 * - 저장본 = 디코딩 → `redactSecretValues` → UTF-8(호출자인 게이트가 만든다). 여기서는 그 글을 blob 으로 넣고 행을 남긴다.
 * - blob 쓰기는 `ContentBlobStore.exclusive` 안에서 put 부터 행 등록까지 한 줄로 선다 — 같은 프로세스의 정리(GC)가 그 사이에 "행 없는 고아"
 *   로 보고 지우지 않게(Plan 168 리뷰 High 와 같은 규칙).
 * - 쿼터: 쓰기 전에 저장소 단위로 여유를 예약한다(`ContextStore.reserve`). 넘으면 쓰지 않고 `quota-exceeded` 로 답한다(지우지 않는다).
 * - 모든 SQL 은 범위(`ProjectScope`)의 `project_id` 를 바인딩한다. `store_generation` 은 행을 쓸 때의 저장소 세대다(정수).
 * - 브랜치 좌표(`branch_id` · `anchor_message_seq`)는 여기서 쓰지 않는다 — 원장 sync 가 tool 메시지를 기록하는 트랜잭션에서
 *   `fillArtifactBranchCoordinates` 로 채운다(§7 "브랜치 좌표").
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 보관 결과는 `metrics`(operation='tool-gate')에 게이트가 남기고, 실패는 분류된
 * `ContextStoreError` 로 호출자에게 간다(호출자는 미보관 사유로 바꿔 모델 · 화면에 정직하게 표시한다). 원문 · 경로는 오류에 싣지 않는다.
 */
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { createSortableId } from "./SortableId.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, withStoreRetry, type SqliteHandle } from "./SqliteDriver.js";
import { ContextStoreError, type IndexState, type MessageSensitivity } from "./types.js";

export type ArtifactSourceKind = "tool-stdout" | "tool-stderr" | "tool-result" | "web" | "mcp" | "file";

export interface ArtifactRowInput {
  sessionId?: string;
  runId?: string;
  toolCallId?: string;
  attempt: number;
  toolName: string;
  sourceKind: ArtifactSourceKind;
  /** 명령 요약 / URL / 파일 상대 경로 / mcp 서버·도구 — 호출자가 `redactSecretValues` 를 건 값. */
  sourceLocator: string;
  lineCount?: number;
  rawSha256?: string;
  rawByteLength?: number;
  rawEncoding?: string;
  fileSha256?: string;
  fileMtime?: string;
  /** file 기반 행의 읽은 구간 바이트 수(디코딩본). */
  byteLength?: number;
  /** file 기반 행이 읽은 줄 구간(1부터, 끝 포함 — Plan 170 v3). 다음 실행이 같은 구간을 다시 읽어 색인한다. */
  readLineStart?: number;
  readLineEnd?: number;
  mimeType: string;
  classification: string;
  exitCode?: number;
  timedOut?: boolean;
  aborted?: boolean;
  truncatedRaw?: boolean;
  redacted?: boolean;
  sensitivity?: MessageSensitivity;
  indexState?: IndexState;
}

export interface StoredArtifact {
  artifactId: string;
  sha256?: string;
  byteLength: number;
  generation: number;
  /** blob 이 이번에 새로 만들어졌는가(같은 내용이 있었으면 false — 해시로 한 번만 저장). */
  createdBlob: boolean;
}

export interface ArtifactRow {
  artifactId: string;
  sessionId?: string;
  branchId?: string;
  anchorMessageSeq?: number;
  toolCallId?: string;
  attempt: number;
  toolName: string;
  sourceKind: ArtifactSourceKind;
  sourceLocator: string;
  blobSha256?: string;
  byteLength: number;
  lineCount?: number;
  representation: string;
  rawSha256?: string;
  rawByteLength?: number;
  rawEncoding?: string;
  fileSha256?: string;
  fileMtime?: string;
  readLineStart?: number;
  readLineEnd?: number;
  classification: string;
  exitCode?: number;
  timedOut: boolean;
  aborted: boolean;
  truncatedRaw: boolean;
  redacted: boolean;
  sensitivity: MessageSensitivity;
  indexState: IndexState;
  storeGeneration?: number;
  createdAt: string;
}

/** 행 하나의 고정 비용 어림(쿼터 예약) — 원장과 같은 값. */
const ROW_OVERHEAD_BYTES = 512;
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

function optionalString(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function optionalNumber(value: unknown): number | undefined {
  return value === null || value === undefined ? undefined : Number(value);
}

export class ArtifactRepository {
  constructor(private readonly store: ContextStore, private readonly scope: ProjectScope) {
    store.assertScope(scope);
  }

  get projectId(): string {
    return this.scope.projectId;
  }

  /**
   * 저장본 글을 blob 으로 넣고 아티팩트 행을 남긴다. 쿼터를 넘으면 `QUOTA_EXCEEDED`. 같은 내용은 blob 하나(행은 호출마다 — 재시도 회차).
   */
  async storeText(text: string, row: ArtifactRowInput): Promise<StoredArtifact> {
    const bytes = Buffer.byteLength(text, "utf8");
    const reserve = bytes + ROW_OVERHEAD_BYTES;
    if (!(await this.store.reserve(reserve))) throw new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
    let written = 0;
    try {
      return await this.store.blobs.exclusive(async () => {
        const put = await this.store.blobs.put(text);
        if (put.created) written += put.byteLength;
        const artifactId = createSortableId("art");
        await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
          this.store.blobs.registerBlobRow(put.sha256, put.byteLength, row.mimeType);
          this.insert(this.store.handle(), artifactId, row, put.sha256, put.byteLength);
        }, SHORT_BEGIN_WAIT));
        written += ROW_OVERHEAD_BYTES;
        this.store.noteWrites(2);
        return { artifactId, sha256: put.sha256, byteLength: put.byteLength, generation: this.store.generation, createdBlob: put.created };
      });
    } finally {
      this.store.settleReservation(reserve, written);
    }
  }

  /** Bounded redacted producer. Reserve each actual chunk before disk, then publish blob/row atomically against GC. */
  async storeStream(chunks: AsyncIterable<string>, maxBytes: number, row: () => ArtifactRowInput): Promise<StoredArtifact> {
    let reserve = ROW_OVERHEAD_BYTES;
    if (!(await this.store.reserve(reserve))) throw new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
    let written = 0;
    let stored: StoredArtifact | undefined;
    const quota = this.store;
    const bounded = async function* (): AsyncIterable<string> {
      let bytes = 0;
      for await (const chunk of chunks) {
        const chunkBytes = Buffer.byteLength(chunk, "utf8");
        bytes += chunkBytes;
        if (bytes > maxBytes) throw new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
        if (!(await quota.reserve(chunkBytes))) throw new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
        reserve += chunkBytes;
        yield chunk;
      }
    };
    try {
      await this.store.blobs.put(bounded(), { register: async put => {
        if (put.created) written += put.byteLength;
        const artifactId = createSortableId("art");
        const metadata = row();
        await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
          this.store.blobs.registerBlobRow(put.sha256, put.byteLength, metadata.mimeType);
          this.insert(this.store.handle(), artifactId, metadata, put.sha256, put.byteLength);
        }, SHORT_BEGIN_WAIT));
        written += ROW_OVERHEAD_BYTES;
        this.store.noteWrites(2);
        stored = { artifactId, sha256: put.sha256, byteLength: put.byteLength, generation: this.store.generation, createdBlob: put.created };
      } });
      return stored!;
    } finally { this.store.settleReservation(reserve, written); }
  }

  /** 파일 기반 행(`source_kind='file'`) — blob 없음, 파일 해시 · 수정 시각 · 읽은 구간만(§5.4 read_file). */
  completeStream(artifactId: string, outcome: { classification: string; exitCode?: number; timedOut: boolean; aborted: boolean }): void {
    this.store.handle().prepare("UPDATE artifacts SET classification=?, exit_code=?, timed_out=?, aborted=? WHERE project_id=? AND artifact_id=?")
      .run(outcome.classification, outcome.exitCode ?? null, outcome.timedOut ? 1 : 0, outcome.aborted ? 1 : 0, this.projectId, artifactId);
  }

  async recordFile(row: ArtifactRowInput & { sourceKind: "file" }): Promise<StoredArtifact> {
    if (!(await this.store.reserve(ROW_OVERHEAD_BYTES))) throw new ContextStoreError("QUOTA_EXCEEDED", "quota-exceeded");
    let written = 0;
    try {
      const artifactId = createSortableId("art");
      await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
        this.insert(this.store.handle(), artifactId, row, undefined, row.byteLength ?? 0);
      }, SHORT_BEGIN_WAIT));
      written = ROW_OVERHEAD_BYTES;
      this.store.noteWrites(1);
      return { artifactId, byteLength: row.byteLength ?? 0, generation: this.store.generation, createdBlob: false };
    } finally {
      this.store.settleReservation(ROW_OVERHEAD_BYTES, written);
    }
  }

  private insert(db: SqliteHandle, artifactId: string, row: ArtifactRowInput, blobSha256: string | undefined, byteLength: number): void {
    const sensitivity = row.sensitivity ?? "project";
    const indexState: IndexState = row.indexState ?? (sensitivity === "restricted" ? "restricted" : "pending");
    db.prepare(
      "INSERT INTO artifacts(artifact_id, project_id, session_id, branch_id, anchor_message_seq, run_id, tool_call_id, attempt, tool_name, source_kind, "
      + "source_locator, blob_sha256, byte_length, line_count, representation, raw_sha256, raw_byte_length, raw_encoding, file_sha256, file_mtime, "
      + "mime_type, classification, exit_code, timed_out, aborted, truncated_raw, redacted, sensitivity, index_state, indexed_at, store_generation, created_at, "
      + "read_line_start, read_line_end) "
      + "VALUES (?, ?, ?, NULL, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'decoded-utf8', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)",
    ).run(
      artifactId, this.projectId, row.sessionId ?? null, row.runId ?? null, row.toolCallId ?? null, Math.max(1, Math.floor(row.attempt)),
      row.toolName, row.sourceKind, row.sourceLocator, blobSha256 ?? null, byteLength, row.lineCount ?? null,
      row.rawSha256 ?? null, row.rawByteLength ?? null, row.rawEncoding ?? null, row.fileSha256 ?? null, row.fileMtime ?? null,
      row.mimeType, row.classification, row.exitCode ?? null, row.timedOut ? 1 : 0, row.aborted ? 1 : 0, row.truncatedRaw ? 1 : 0,
      row.redacted ? 1 : 0, sensitivity, indexState, this.store.generation, this.store.now(),
      row.readLineStart ?? null, row.readLineEnd ?? null,
    );
  }

  /** 게이트 지표 행(operation='tool-gate') — 최선의 노력. 실패해도 던지지 않는다. */
  async recordMetric(input: { sessionId?: string; rawBytes: number; returnedBytes: number; durationMs: number; success: boolean; detail: Record<string, unknown> }): Promise<boolean> {
    try {
      await withStoreRetry(() => withImmediateTransaction(this.store.handle(), () => {
        this.store.handle().prepare(
          "INSERT INTO metrics(project_id, session_id, operation, raw_bytes, returned_bytes, duration_ms, success, detail_json, created_at) VALUES (?, ?, 'tool-gate', ?, ?, ?, ?, ?, ?)",
        ).run(
          this.projectId, input.sessionId ?? null, Math.max(0, Math.floor(input.rawBytes)), Math.max(0, Math.floor(input.returnedBytes)),
          Math.max(0, Math.floor(input.durationMs)), input.success ? 1 : 0, JSON.stringify(input.detail), this.store.now(),
        );
      }, SHORT_BEGIN_WAIT));
      this.store.noteWrites(1);
      return true;
    } catch {
      return false;
    }
  }

  /** 행 하나(이 프로젝트 범위). 없으면 `undefined` — 모델이 쓴 `art_…` 는 이 조회로 존재를 확인한다(§5.7). */
  get(artifactId: string): ArtifactRow | undefined {
    const row = this.store.handle().prepare("SELECT * FROM artifacts WHERE project_id = ? AND artifact_id = ?").get(this.projectId, artifactId);
    return row ? toArtifactRow(row) : undefined;
  }

  /** 한 세션 · 한 tool 호출의 행들(재시도 회차 순). */
  forToolCall(sessionId: string, toolCallId: string): ArtifactRow[] {
    return this.store.handle()
      .prepare("SELECT * FROM artifacts WHERE project_id = ? AND session_id = ? AND tool_call_id = ? ORDER BY attempt, created_at, artifact_id")
      .all(this.projectId, sessionId, toolCallId)
      .map(toArtifactRow);
  }

  /** 저장본 전체(해시 검증). Plan 170 의 복원이 이 위에 선다. */
  async readStored(artifactId: string): Promise<{ row: ArtifactRow; text: string } | undefined> {
    const row = this.get(artifactId);
    if (!row?.blobSha256) return undefined;
    const data = await this.store.blobs.getVerified(row.blobSha256);
    return { row, text: new TextDecoder("utf-8").decode(data) };
  }
}

function toArtifactRow(row: Record<string, unknown>): ArtifactRow {
  return {
    artifactId: String(row.artifact_id),
    ...(optionalString(row.session_id) !== undefined ? { sessionId: optionalString(row.session_id)! } : {}),
    ...(optionalString(row.branch_id) !== undefined ? { branchId: optionalString(row.branch_id)! } : {}),
    ...(optionalNumber(row.anchor_message_seq) !== undefined ? { anchorMessageSeq: optionalNumber(row.anchor_message_seq)! } : {}),
    ...(optionalString(row.tool_call_id) !== undefined ? { toolCallId: optionalString(row.tool_call_id)! } : {}),
    attempt: Number(row.attempt) || 1,
    toolName: String(row.tool_name),
    sourceKind: String(row.source_kind) as ArtifactSourceKind,
    sourceLocator: String(row.source_locator),
    ...(optionalString(row.blob_sha256) !== undefined ? { blobSha256: optionalString(row.blob_sha256)! } : {}),
    byteLength: Number(row.byte_length) || 0,
    ...(optionalNumber(row.line_count) !== undefined ? { lineCount: optionalNumber(row.line_count)! } : {}),
    representation: String(row.representation),
    ...(optionalString(row.raw_sha256) !== undefined ? { rawSha256: optionalString(row.raw_sha256)! } : {}),
    ...(optionalNumber(row.raw_byte_length) !== undefined ? { rawByteLength: optionalNumber(row.raw_byte_length)! } : {}),
    ...(optionalString(row.raw_encoding) !== undefined ? { rawEncoding: optionalString(row.raw_encoding)! } : {}),
    ...(optionalString(row.file_sha256) !== undefined ? { fileSha256: optionalString(row.file_sha256)! } : {}),
    ...(optionalString(row.file_mtime) !== undefined ? { fileMtime: optionalString(row.file_mtime)! } : {}),
    ...(optionalNumber(row.read_line_start) !== undefined ? { readLineStart: optionalNumber(row.read_line_start)! } : {}),
    ...(optionalNumber(row.read_line_end) !== undefined ? { readLineEnd: optionalNumber(row.read_line_end)! } : {}),
    classification: String(row.classification),
    ...(optionalNumber(row.exit_code) !== undefined ? { exitCode: optionalNumber(row.exit_code)! } : {}),
    timedOut: Number(row.timed_out) === 1,
    aborted: Number(row.aborted) === 1,
    truncatedRaw: Number(row.truncated_raw) === 1,
    redacted: Number(row.redacted) === 1,
    sensitivity: String(row.sensitivity) as MessageSensitivity,
    indexState: String(row.index_state) as IndexState,
    ...(optionalNumber(row.store_generation) !== undefined ? { storeGeneration: optionalNumber(row.store_generation)! } : {}),
    createdAt: String(row.created_at),
  };
}

/**
 * 원장 sync 의 ② 배치 트랜잭션 안에서 — 같은 `(project_id, session_id, tool_call_id)` 의 아티팩트 행(재시도 회차 모두) 가운데
 * `branch_id IS NULL` 인 것을 그 tool 메시지 행의 `(branch_id, seq)` 로 채운다(Plan 169 §7 "브랜치 좌표", 3차 수정). 멱등 — 이미 채운
 * 행은 바꾸지 않는다. 같은 tool id 의 tool 행이 여러 브랜치에 있으면 head 브랜치의 것을, 없으면 가장 뒤의 것을 쓴다.
 */
export function fillArtifactBranchCoordinates(db: SqliteHandle, projectId: string, sessionId: string, headBranch: string, filled?: string[]): number {
  // 같은 tool call id 를 턴마다 다시 쓰는 provider(`call_0`)가 있다 — run 이 둘 다 알려져 있으면 같은 run 의 tool 메시지만 짝으로 본다(리뷰 의심
  // 항목 확인: 앞 run 의 NULL 아티팩트가 뒤 run 의 좌표를 받았다).
  const sameCall = "m.project_id = artifacts.project_id AND m.session_id = artifacts.session_id AND m.tool_call_id = artifacts.tool_call_id AND m.role = 'tool' "
    + "AND (artifacts.run_id IS NULL OR m.run_id IS NULL OR m.run_id = artifacts.run_id)";
  const pick = `FROM messages m WHERE ${sameCall} ORDER BY (m.branch_id = ?) DESC, m.seq DESC LIMIT 1`;
  // Plan 170 리뷰 M-5: 이번에 채울 아티팩트를 먼저 모은다 — 청크 좌표 갱신이 그 원천만 보게(호출자가 `filled` 를 넘길 때만).
  if (filled) {
    for (const row of db.prepare(
      "SELECT artifact_id FROM artifacts WHERE project_id = ? AND session_id = ? AND branch_id IS NULL AND tool_call_id IS NOT NULL "
      + `AND EXISTS (SELECT 1 FROM messages m WHERE ${sameCall})`,
    ).all(projectId, sessionId)) filled.push(String(row.artifact_id));
  }
  const result = db.prepare(
    `UPDATE artifacts SET branch_id = (SELECT m.branch_id ${pick}), anchor_message_seq = (SELECT m.seq ${pick}) `
    + "WHERE project_id = ? AND session_id = ? AND branch_id IS NULL AND tool_call_id IS NOT NULL "
    + `AND EXISTS (SELECT 1 FROM messages m WHERE ${sameCall})`,
  ).run(headBranch, headBranch, projectId, sessionId);
  return Number(result.changes) || 0;
}
