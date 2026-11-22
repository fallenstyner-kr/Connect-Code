/**
 * 컨텍스트 저장소 스키마와 마이그레이션 — Plan 168 §6.
 *
 * v1 은 168 이 만든다. v2(169 artifacts) · v3(170 청크 · FTS) · v4(171 이벤트) · v5(172 블록)는 각 단계가 이 목록 끝에 더한다 —
 * 착지 순서는 168 → 169 → 170 → 171 → 172 로 고정이다(§6.3). 모든 행은 `project_id` 를 가진 복합키다(2차 개정).
 *
 * 규칙(§6.3):
 * - 마이그레이션은 `withImmediateTransaction` 안에서 순서대로 하고, 각 단계 뒤 `PRAGMA foreign_key_check` 가 0행이어야 한다.
 * - 이 앱이 아는 판보다 새 DB(`schema_migrations` 최대 판 또는 `store_meta.min_reader_version`)는 `schema-newer` — 읽기 전용으로도
 *   열지 않는다(내려가기 금지). 판정은 `ContextStore` 가 한다.
 * - 실패하면 트랜잭션이 롤백되어 DB 파일은 그대로다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — SQL 문자열과 적용 순서뿐이다. 실패는 분류된 `ContextStoreError` 로 호출자에게 간다.
 */
import { createHash } from "node:crypto";
import { redactUnverifiedKeyText } from "../runtime/LogRedaction.js";
import { ContextStoreError } from "./types.js";
import { withImmediateTransaction, type SqliteHandle } from "./SqliteDriver.js";

export interface ContextStoreMigration {
  version: number;
  description: string;
  statements: readonly string[];
  /** SQL 로 쓸 수 없는 데이터 갱신(같은 트랜잭션 안, 문장 뒤). */
  apply?: (db: SqliteHandle) => void;
}

/** 이 판이 남기는 최소 판독 판 — 이보다 낮은 앱은 이 DB 를 열지 않는다. */
export const MIN_READER_VERSION = 1;

const V1_STATEMENTS: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS schema_migrations (
  version     INTEGER PRIMARY KEY,
  description TEXT NOT NULL,
  applied_at  TEXT NOT NULL,
  app_version TEXT NOT NULL
)`,
  `CREATE TABLE IF NOT EXISTS store_meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
)`,
  `CREATE TABLE IF NOT EXISTS projects (
  project_id     TEXT PRIMARY KEY,
  canonical_root TEXT NOT NULL,
  display_name   TEXT NOT NULL,
  created_at     TEXT NOT NULL
)`,
  `CREATE TABLE IF NOT EXISTS sessions (
  project_id            TEXT NOT NULL REFERENCES projects(project_id),
  session_id            TEXT NOT NULL,
  head_branch           TEXT NOT NULL DEFAULT 'b0',
  version               INTEGER NOT NULL DEFAULT 0,
  last_session_file     TEXT,
  ledger_synced_through INTEGER NOT NULL DEFAULT 0,
  view_digest           TEXT,
  ledger_lag            INTEGER NOT NULL DEFAULT 0,
  ledger_lag_runs       INTEGER NOT NULL DEFAULT 0,
  created_at            TEXT NOT NULL,
  updated_at            TEXT NOT NULL,
  PRIMARY KEY(project_id, session_id)
)`,
  "CREATE INDEX IF NOT EXISTS ix_sessions_project ON sessions(project_id, updated_at)",
  `CREATE TABLE IF NOT EXISTS branches (
  project_id       TEXT NOT NULL,
  session_id       TEXT NOT NULL,
  branch_id        TEXT NOT NULL,
  parent_branch_id TEXT,
  fork_after_seq   INTEGER,
  reason           TEXT NOT NULL CHECK(reason IN ('root','rewind','undo','edit','import','divergence')),
  created_at       TEXT NOT NULL,
  PRIMARY KEY(project_id, session_id, branch_id),
  FOREIGN KEY(project_id, session_id) REFERENCES sessions(project_id, session_id)
)`,
  `CREATE TABLE IF NOT EXISTS messages (
  project_id      TEXT NOT NULL,
  message_id      TEXT NOT NULL,
  session_id      TEXT NOT NULL,
  branch_id       TEXT NOT NULL,
  seq             INTEGER NOT NULL,
  role            TEXT NOT NULL CHECK(role IN ('system','user','assistant','tool')),
  origin          TEXT NOT NULL CHECK(origin IN ('client','tool','runtime','synthetic','hook','plan')),
  canonical_json  TEXT,
  blob_sha256     TEXT,
  content_sha256  TEXT NOT NULL,
  original_sha256 TEXT NOT NULL,
  redacted        INTEGER NOT NULL DEFAULT 0,
  redaction_rules TEXT,
  sensitivity     TEXT NOT NULL DEFAULT 'project' CHECK(sensitivity IN ('project','restricted')),
  byte_length     INTEGER NOT NULL,
  tool_call_id    TEXT,
  run_id          TEXT,
  view_state      TEXT NOT NULL DEFAULT 'live' CHECK(view_state IN ('live','compacted-out')),
  adopted         INTEGER NOT NULL DEFAULT 0,
  index_state     TEXT NOT NULL DEFAULT 'pending' CHECK(index_state IN ('pending','indexed','skipped','restricted')),
  indexed_at      TEXT,
  created_at      TEXT NOT NULL,
  PRIMARY KEY(project_id, message_id),
  UNIQUE(project_id, session_id, branch_id, seq),
  FOREIGN KEY(project_id, session_id) REFERENCES sessions(project_id, session_id),
  FOREIGN KEY(project_id, session_id, branch_id) REFERENCES branches(project_id, session_id, branch_id),
  CHECK((canonical_json IS NULL) <> (blob_sha256 IS NULL))
)`,
  "CREATE INDEX IF NOT EXISTS ix_messages_toolcall ON messages(project_id, session_id, tool_call_id)",
  "CREATE INDEX IF NOT EXISTS ix_messages_pending ON messages(project_id, index_state) WHERE index_state = 'pending'",
  `CREATE TABLE IF NOT EXISTS blobs (
  sha256      TEXT PRIMARY KEY,
  byte_length INTEGER NOT NULL,
  mime_type   TEXT NOT NULL DEFAULT 'application/octet-stream',
  created_at  TEXT NOT NULL,
  verified_at TEXT,
  state       TEXT NOT NULL DEFAULT 'present' CHECK(state IN ('present','missing','corrupt'))
)`,
  `CREATE TABLE IF NOT EXISTS metrics (
  id                      INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id              TEXT NOT NULL,
  session_id              TEXT,
  operation               TEXT NOT NULL,
  raw_bytes               INTEGER NOT NULL DEFAULT 0,
  returned_bytes          INTEGER NOT NULL DEFAULT 0,
  estimated_input_tokens  INTEGER,
  provider_input_tokens   INTEGER,
  provider_cached_tokens  INTEGER,
  duration_ms             INTEGER,
  success                 INTEGER NOT NULL,
  detail_json             TEXT,
  created_at              TEXT NOT NULL
)`,
  "CREATE INDEX IF NOT EXISTS ix_metrics_session ON metrics(project_id, session_id, created_at)",
];

/**
 * v2 — 도구 출력 아티팩트(Plan 169 §7). 저장본 = 디코딩 → `redactSecretValues` → UTF-8. 원래 바이트는 보관하지 않고 `raw_*` 로만 남긴다.
 * 세션 FK 는 두지 않는다 — 게이트는 원장 sync 보다 먼저 행을 쓸 수 있다(조회는 언제나 `(project_id, session_id)` 바인딩). 브랜치 좌표는
 * 원장 sync 가 같은 tool 메시지를 기록하는 트랜잭션에서 채운다.
 */
const V2_STATEMENTS: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS artifacts (
  artifact_id        TEXT PRIMARY KEY,
  project_id         TEXT NOT NULL REFERENCES projects(project_id),
  session_id         TEXT,
  branch_id          TEXT,
  anchor_message_seq INTEGER,
  run_id             TEXT,
  tool_call_id       TEXT,
  attempt            INTEGER NOT NULL DEFAULT 1,
  tool_name          TEXT NOT NULL,
  source_kind        TEXT NOT NULL CHECK(source_kind IN ('tool-stdout','tool-stderr','tool-result','web','mcp','file')),
  source_locator     TEXT NOT NULL,
  blob_sha256        TEXT REFERENCES blobs(sha256),
  byte_length        INTEGER NOT NULL,
  line_count         INTEGER,
  representation     TEXT NOT NULL DEFAULT 'decoded-utf8',
  raw_sha256         TEXT,
  raw_byte_length    INTEGER,
  raw_encoding       TEXT,
  file_sha256        TEXT,
  file_mtime         TEXT,
  mime_type          TEXT NOT NULL,
  classification     TEXT NOT NULL,
  exit_code          INTEGER,
  timed_out          INTEGER NOT NULL DEFAULT 0,
  aborted            INTEGER NOT NULL DEFAULT 0,
  truncated_raw      INTEGER NOT NULL DEFAULT 0,
  redacted           INTEGER NOT NULL DEFAULT 0,
  sensitivity        TEXT NOT NULL DEFAULT 'project' CHECK(sensitivity IN ('project','restricted')),
  index_state        TEXT NOT NULL DEFAULT 'pending' CHECK(index_state IN ('pending','indexed','skipped','restricted')),
  indexed_at         TEXT,
  store_generation   INTEGER,
  created_at         TEXT NOT NULL,
  CHECK((blob_sha256 IS NOT NULL) OR (source_kind = 'file'))
)`,
  "CREATE INDEX IF NOT EXISTS ix_artifacts_session ON artifacts(project_id, session_id, created_at)",
  "CREATE INDEX IF NOT EXISTS ix_artifacts_toolcall ON artifacts(project_id, session_id, tool_call_id, attempt)",
  "CREATE INDEX IF NOT EXISTS ix_artifacts_locator ON artifacts(project_id, source_locator)",
  "CREATE INDEX IF NOT EXISTS ix_artifacts_pending ON artifacts(project_id, index_state) WHERE index_state = 'pending'",
  "CREATE INDEX IF NOT EXISTS ix_artifacts_blob ON artifacts(blob_sha256) WHERE blob_sha256 IS NOT NULL",
];

/**
 * v3 — 청크 · FTS 색인 · 줄 색인 · 회상 기록(Plan 170 §4). 색인 상태는 이 표가 아니라 원천 표(v1 `messages` · v2 `artifacts`)의
 * `index_state` · `indexed_at` 이 가진다 — 여기서는 읽고 쓰기만 한다.
 *
 * - 청크는 원천 단위 **세대**(`generation`)로 쌓고, 마지막 게시 트랜잭션에서만 `published=1` 이 된다(§6.0). 검색은 `published=1` 만 본다.
 * - FTS 두 벌(unicode61 + trigram)은 external content 라 `REPLACE` 를 쓰지 않는다 — 청크는 INSERT 만, 재색인은 세대 교체.
 * - FTS 트리거는 `heading` · `body` 갱신에만 걸린다 — 게시 · 브랜치 좌표 갱신은 FTS 를 건드리지 않는다.
 * - `artifacts.read_line_start` · `read_line_end`(파일 기반 행이 읽은 줄 구간)는 이 판에서 더한다 — CLI 가 끝난 뒤 남은 큰 읽은 구간을
 *   다음 실행이 파일에서 다시 읽어 색인하려면 구간이 필요하다(구현 기록 §16.2).
 */
const V3_STATEMENTS: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS content_chunks (
  chunk_id       INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id     TEXT NOT NULL REFERENCES projects(project_id),
  source_type    TEXT NOT NULL CHECK(source_type IN ('artifact','message','event','block')),
  source_id      TEXT NOT NULL,
  session_id     TEXT,
  branch_id      TEXT,
  source_seq     INTEGER,
  generation     INTEGER NOT NULL DEFAULT 1,
  published      INTEGER NOT NULL DEFAULT 0 CHECK(published IN (0,1)),
  representation TEXT NOT NULL DEFAULT 'decoded-utf8',
  heading        TEXT NOT NULL DEFAULT '',
  body           TEXT NOT NULL,
  content_type   TEXT NOT NULL,
  language       TEXT,
  line_start     INTEGER NOT NULL,
  line_end       INTEGER NOT NULL,
  byte_start     INTEGER NOT NULL,
  byte_end       INTEGER NOT NULL,
  ordinal        INTEGER NOT NULL,
  continuation   INTEGER NOT NULL DEFAULT 0,
  chunk_sha256   TEXT NOT NULL,
  evidence       INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,
  UNIQUE(project_id, source_type, source_id, generation, ordinal)
)`,
  "CREATE INDEX IF NOT EXISTS ix_chunks_scope ON content_chunks(project_id, session_id, branch_id, source_seq)",
  `CREATE VIRTUAL TABLE IF NOT EXISTS chunk_fts USING fts5(
  heading, body,
  content='content_chunks', content_rowid='chunk_id',
  tokenize='unicode61 remove_diacritics 2',
  prefix='2 3'
)`,
  `CREATE VIRTUAL TABLE IF NOT EXISTS chunk_trigram USING fts5(
  heading, body,
  content='content_chunks', content_rowid='chunk_id',
  tokenize='trigram'
)`,
  `CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON content_chunks BEGIN
  INSERT INTO chunk_fts(rowid, heading, body) VALUES (new.chunk_id, new.heading, new.body);
  INSERT INTO chunk_trigram(rowid, heading, body) VALUES (new.chunk_id, new.heading, new.body);
END`,
  `CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON content_chunks BEGIN
  INSERT INTO chunk_fts(chunk_fts, rowid, heading, body) VALUES ('delete', old.chunk_id, old.heading, old.body);
  INSERT INTO chunk_trigram(chunk_trigram, rowid, heading, body) VALUES ('delete', old.chunk_id, old.heading, old.body);
END`,
  `CREATE TRIGGER IF NOT EXISTS chunks_au AFTER UPDATE OF heading, body ON content_chunks BEGIN
  INSERT INTO chunk_fts(chunk_fts, rowid, heading, body) VALUES ('delete', old.chunk_id, old.heading, old.body);
  INSERT INTO chunk_fts(rowid, heading, body) VALUES (new.chunk_id, new.heading, new.body);
  INSERT INTO chunk_trigram(chunk_trigram, rowid, heading, body) VALUES ('delete', old.chunk_id, old.heading, old.body);
  INSERT INTO chunk_trigram(rowid, heading, body) VALUES (new.chunk_id, new.heading, new.body);
END`,
  `CREATE TABLE IF NOT EXISTS artifact_line_index (
  project_id  TEXT NOT NULL,
  artifact_id TEXT NOT NULL,
  line_no     INTEGER NOT NULL,
  byte_offset INTEGER NOT NULL,
  PRIMARY KEY(project_id, artifact_id, line_no)
)`,
  `CREATE TABLE IF NOT EXISTS recall_deliveries (
  project_id  TEXT NOT NULL,
  session_id  TEXT NOT NULL,
  source_type TEXT NOT NULL,
  source_id   TEXT NOT NULL,
  state       TEXT NOT NULL CHECK(state IN ('offered','sent')),
  updated_at  TEXT NOT NULL,
  PRIMARY KEY(project_id, session_id, source_type, source_id)
)`,
  "ALTER TABLE artifacts ADD COLUMN read_line_start INTEGER",
  "ALTER TABLE artifacts ADD COLUMN read_line_end INTEGER",
];

/**
 * v4 — 세션 이벤트 저널 · 체크포인트 · 클라이언트별 소비 · 클라이언트 run 기록(Plan 171 §5, 최종 DDL 그대로).
 *
 * - `session_events.event_type` 에는 CHECK 를 두지 않는다 — 타입 정본은 `eventSchemas.ts` 의 표이고 가드가 거절한다(새 타입마다 표를
 *   재작성하지 않게). 색인 두 열은 v1 · v2 원천 표와 같은 CHECK(Plan 170 §4 머리).
 * - `branches.fork_after_event_seq` 는 부모 브랜치 이벤트를 이 seq 까지 상속한다(NULL = 아직 계산하지 않음 — 처음 읽거나 첫 이벤트를
 *   쓰기 전에 계산해 기록한다, §5).
 */
const V4_STATEMENTS: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS session_events (
  project_id       TEXT NOT NULL REFERENCES projects(project_id),
  event_id         TEXT NOT NULL,
  session_id       TEXT NOT NULL,
  branch_id        TEXT NOT NULL,
  seq              INTEGER NOT NULL,
  event_type       TEXT NOT NULL,
  priority         INTEGER NOT NULL CHECK(priority BETWEEN 1 AND 3),
  actor            TEXT NOT NULL CHECK(actor IN ('user','agent','tool','system')),
  data_json        TEXT NOT NULL,
  source_messages  TEXT NOT NULL DEFAULT '[]',
  source_artifacts TEXT NOT NULL DEFAULT '[]',
  run_id           TEXT,
  tool_call_id     TEXT,
  dedupe_key       TEXT NOT NULL,
  index_state      TEXT NOT NULL DEFAULT 'pending' CHECK(index_state IN ('pending','indexed','skipped','restricted')),
  indexed_at       TEXT,
  created_at       TEXT NOT NULL,
  PRIMARY KEY(project_id, event_id),
  UNIQUE(project_id, session_id, branch_id, seq),
  UNIQUE(project_id, session_id, dedupe_key),
  FOREIGN KEY(project_id, session_id) REFERENCES sessions(project_id, session_id),
  FOREIGN KEY(project_id, session_id, branch_id) REFERENCES branches(project_id, session_id, branch_id)
)`,
  "CREATE INDEX IF NOT EXISTS ix_events_priority ON session_events(project_id, session_id, branch_id, priority, seq)",
  "CREATE INDEX IF NOT EXISTS ix_events_type ON session_events(project_id, session_id, branch_id, event_type, seq)",
  "CREATE INDEX IF NOT EXISTS ix_events_run ON session_events(project_id, session_id, branch_id, run_id, seq)",
  "CREATE INDEX IF NOT EXISTS ix_events_index ON session_events(project_id, index_state)",
  "ALTER TABLE branches ADD COLUMN fork_after_event_seq INTEGER",
  `CREATE TABLE IF NOT EXISTS checkpoints (
  project_id      TEXT NOT NULL REFERENCES projects(project_id),
  checkpoint_id   TEXT NOT NULL,
  session_id      TEXT NOT NULL,
  branch_id       TEXT NOT NULL,
  event_cursor    INTEGER NOT NULL,
  trigger         TEXT NOT NULL CHECK(trigger IN ('pre-compact','run-end','session-end','manual','resume')),
  snapshot_json   TEXT NOT NULL,
  content_sha256  TEXT NOT NULL,
  snapshot_sha256 TEXT NOT NULL,
  byte_length     INTEGER NOT NULL,
  model_id        TEXT,
  context_window  INTEGER,
  budget_bytes    INTEGER,
  created_at      TEXT NOT NULL,
  PRIMARY KEY(project_id, checkpoint_id),
  FOREIGN KEY(project_id, session_id) REFERENCES sessions(project_id, session_id),
  FOREIGN KEY(project_id, session_id, branch_id) REFERENCES branches(project_id, session_id, branch_id)
)`,
  "CREATE INDEX IF NOT EXISTS ix_checkpoints_session ON checkpoints(project_id, session_id, branch_id, event_cursor)",
  `CREATE TABLE IF NOT EXISTS snapshot_consumptions (
  project_id         TEXT NOT NULL REFERENCES projects(project_id),
  session_id         TEXT NOT NULL,
  client_instance_id TEXT NOT NULL,
  checkpoint_id      TEXT NOT NULL,
  payload_digest     TEXT NOT NULL,
  state              TEXT NOT NULL CHECK(state IN ('offered','sent')),
  consumed_at        TEXT NOT NULL,
  PRIMARY KEY(project_id, session_id, client_instance_id, checkpoint_id, payload_digest),
  FOREIGN KEY(project_id, checkpoint_id) REFERENCES checkpoints(project_id, checkpoint_id)
)`,
  `CREATE TABLE IF NOT EXISTS client_runs (
  project_id         TEXT NOT NULL REFERENCES projects(project_id),
  client_instance_id TEXT NOT NULL,
  last_session_id    TEXT NOT NULL,
  last_session_file  TEXT,
  last_run_ended_at  TEXT NOT NULL,
  PRIMARY KEY(project_id, client_instance_id)
)`,
  "CREATE INDEX IF NOT EXISTS ix_client_runs_session ON client_runs(project_id, last_session_id, last_run_ended_at)",
  // Plan 170 독립 리뷰 H-1: 청크 본문 · 제목은 넣기 직전에 비밀 값을 가린다 — 가렸는지 표시(검색 hit 의 `redacted`). v3 는 착지 전이라
  // 이 판에 더한다(v3 로 이미 만든 DB 도 이 ALTER 로 열이 생긴다).
  "ALTER TABLE content_chunks ADD COLUMN redacted INTEGER NOT NULL DEFAULT 0",
  /*
   * Plan 170 독립 리뷰 M-3: 원천마다 지금 게시된 세대 하나를 가리키는 표. 게시는 이 행 하나의 UPSERT 라 원자적이고 싸다 — 예전처럼 청크 행
   * 전부의 `published` 를 한 트랜잭션에서 바꾸면 행(본문 포함) 페이지를 모두 다시 써서 20 MiB 원천의 게시가 약 370 ms 이벤트 루프를 막았다.
   * 검색 · 복원은 이 표로 게시 세대를 판정하고, `content_chunks.published` 는 게시 뒤 작은 배치로 맞추는 표시다. v3 DB 는 여기서 채운다.
   */
  `CREATE TABLE IF NOT EXISTS chunk_publications (
  project_id  TEXT NOT NULL,
  source_type TEXT NOT NULL,
  source_id   TEXT NOT NULL,
  generation  INTEGER NOT NULL,
  PRIMARY KEY(project_id, source_type, source_id)
)`,
  "INSERT OR IGNORE INTO chunk_publications(project_id, source_type, source_id, generation) "
  + "SELECT project_id, source_type, source_id, MAX(generation) FROM content_chunks WHERE published = 1 GROUP BY project_id, source_type, source_id",
];

/**
 * v5 — 압축 블록 DAG(Plan 172 §4.2, 최종 DDL 그대로).
 *
 * - `compression_children.child_id` 는 다형 참조(메시지 · 블록)라 FK 로 묶지 못한다 — 커밋 트랜잭션의 존재 확인과 doctor 의 정기 무결성
 *   검사(`CompressionLedger.integrity`)가 맡는다. `ix_children_child` 는 자식 → 부모 역조회(supersede · frontier 복구)용.
 * - `index_state` 열의 DDL 기본값 `'pending'` 은 원천 표 공통 정의(Plan 170 §4 머리)라 두고, 블록 행은 넣을 때 값을 명시한다 — 단계 A 의
 *   `pending` 블록은 `skipped`, 단계 C 의 `active` 전환이 같은 트랜잭션에서 `pending` 으로 바꾼다(미완 블록은 색인하지 않는다).
 * - `session_file` 의 절대 경로는 DB 에만 둔다(doctor · 화면 · 지원 번들에는 싣지 않는다).
 */
const V5_STATEMENTS: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS compression_blocks (
  project_id       TEXT NOT NULL REFERENCES projects(project_id),
  block_id         TEXT NOT NULL,
  session_id       TEXT NOT NULL,
  branch_id        TEXT NOT NULL,
  tier             INTEGER NOT NULL CHECK(tier BETWEEN 1 AND 3),
  status           TEXT NOT NULL CHECK(status IN ('pending','active','superseded','rejected','orphaned')),
  status_reason    TEXT,
  method           TEXT NOT NULL CHECK(method IN ('semantic','deterministic')),
  range_start      INTEGER NOT NULL,
  range_end        INTEGER NOT NULL,
  summary_text     TEXT NOT NULL,
  facts_json       TEXT NOT NULL,
  anchors_json     TEXT,
  input_tokens     INTEGER NOT NULL,
  summary_tokens   INTEGER NOT NULL,
  source_digest    TEXT NOT NULL,
  summary_digest   TEXT NOT NULL,
  quality_score    REAL,
  quality_json     TEXT,
  model_id         TEXT NOT NULL,
  attempt          INTEGER NOT NULL DEFAULT 1,
  low_utility      INTEGER NOT NULL DEFAULT 0 CHECK(low_utility IN (0,1)),
  owner_run_id     TEXT,
  writer_id        TEXT,
  view_digest      TEXT,
  view_durability  TEXT NOT NULL DEFAULT 'memory' CHECK(view_durability IN ('memory','durable')),
  session_file     TEXT,
  store_generation INTEGER,
  index_state      TEXT NOT NULL DEFAULT 'pending' CHECK(index_state IN ('pending','indexed','skipped','restricted')),
  indexed_at       TEXT,
  version          INTEGER NOT NULL DEFAULT 0,
  created_at       TEXT NOT NULL,
  PRIMARY KEY(project_id, block_id),
  FOREIGN KEY(project_id, session_id) REFERENCES sessions(project_id, session_id),
  FOREIGN KEY(project_id, session_id, branch_id) REFERENCES branches(project_id, session_id, branch_id),
  CHECK(range_start <= range_end)
)`,
  "CREATE INDEX IF NOT EXISTS ix_blocks_range ON compression_blocks(project_id, session_id, branch_id, status, range_start, range_end)",
  "CREATE INDEX IF NOT EXISTS ix_blocks_reconcile ON compression_blocks(project_id, session_id, status, view_durability)",
  "CREATE INDEX IF NOT EXISTS ix_blocks_index ON compression_blocks(project_id, index_state)",
  `CREATE TABLE IF NOT EXISTS compression_children (
  project_id TEXT NOT NULL,
  block_id   TEXT NOT NULL,
  child_type TEXT NOT NULL CHECK(child_type IN ('message','block')),
  child_id   TEXT NOT NULL,
  position   INTEGER NOT NULL,
  PRIMARY KEY(project_id, block_id, position),
  UNIQUE(project_id, block_id, child_type, child_id),
  FOREIGN KEY(project_id, block_id) REFERENCES compression_blocks(project_id, block_id)
)`,
  "CREATE INDEX IF NOT EXISTS ix_children_child ON compression_children(project_id, child_type, child_id)",
];

/**
 * v6 — 파일 원천 청크의 재색인 표시(Plan 170 §16.7.1 재검토 후속 3 · secret-values/2). 이전 빌드가 청크 단위로 가린 파일 원천 청크
 * (`representation='decoded-utf8'` — 지금은 글 전체를 가린 `redacted-utf8`)가 남은 DB 에서, 그 파일 원천을 다시 색인 대상(`pending`)으로 두고
 * 게시를 거둔다(옛 세대 퇴역 — 검색에서 빠지고 다음 색인이 새 세대를 게시한다). 미배포 판이지만 개발 DB 의 비밀이 옛 청크로 검색되지 않게.
 * 스키마(표 · 열)는 바꾸지 않는다.
 */
const V6_STATEMENTS: readonly string[] = [
  "UPDATE artifacts SET index_state = 'pending', indexed_at = NULL WHERE source_kind = 'file' AND index_state IN ('indexed','skipped') "
  + "AND EXISTS (SELECT 1 FROM content_chunks AS c WHERE c.project_id = artifacts.project_id AND c.source_type = 'artifact' AND c.source_id = artifacts.artifact_id AND c.representation = 'decoded-utf8')",
  "DELETE FROM chunk_publications WHERE source_type = 'artifact' AND EXISTS (SELECT 1 FROM content_chunks AS c WHERE c.project_id = chunk_publications.project_id "
  + "AND c.source_type = 'artifact' AND c.source_id = chunk_publications.source_id AND c.representation = 'decoded-utf8' "
  + "AND EXISTS (SELECT 1 FROM artifacts AS a WHERE a.project_id = c.project_id AND a.artifact_id = c.source_id AND a.source_kind = 'file'))",
];

/**
 * v7 — 검증할 문맥이 없는 부분 읽기 청크의 제자리 다시 가림(갭 보고서 #5 · 리뷰 L3 · R3). 파일 해시가 없고(`file_sha256 IS NULL` — 게이트 해시 상한
 * 16 MiB 초과) 줄 구간이 있는(`read_line_start IS NOT NULL`) 파일 원천의 청크는 예전 규칙(키 본문 4줄 덩어리)으로 가려져 1~3줄 키 본문이 원문으로
 * 남았을 수 있다. 그 원천은 다시 색인할 수 없다(글은 읽은 때 게이트가 넘긴 것뿐 — 파일 원천은 blob 이 없고 해시가 없어 파일을 다시 읽어 검증할 수도
 * 없다). 그래서 청크를 지우지 않고(큰 로그의 부분 읽기 검색을 잃지 않게) 본문에 지금 규칙(`redactUnverifiedKeyText` — 줄 단위라 청크 경계와 무관)을
 * 제자리에서 다시 적용하고, **바뀐 행만** `UPDATE` 한다 — 트리거(`chunks_au`)가 FTS 두 벌을 고친다. 바뀐 행은 `redacted=1`, `chunk_sha256` 은 새 본문
 * 기준. 표 · 열은 그대로.
 *
 * 한계(리뷰 R6): 해시가 **있는** 원천 가운데 색인 당시 파일이 이미 바뀌어 같은 예전 규칙으로 색인된 부분 읽기 청크는 대상이 아니다 — 지금의 DB 로는
 * 그 청크가 검증 문맥으로 색인됐는지 아닌지 구별할 수 없고(파일을 다시 읽어 그때의 내용과 대조할 수 없다), 해시 있는 부분 읽기 전체에 한 줄 규칙을
 * 덮어쓰면 검증된 색인에 과잉 가림을 만든다. 새로 색인하는 것은 이미 한 줄 규칙을 쓴다(`ContextIndexer.textOf`).
 *
 * 이 트리의 개발 판에서 잠시 v7 이 "그 청크를 지우는" 정의였다(배포 전). 그 판으로 v7 이 이미 적용된 DB 는 해당 청크가 이미 없으므로(남은 비밀 없음,
 * 검색만 잃었다) 다시 할 것이 없다 — 그래서 v8 로 올리지 않고 v7 정의를 바꿨다.
 */
const V7_STATEMENTS: readonly string[] = [];

function applyV7(db: SqliteHandle): void {
  const rows = db.prepare(
    "SELECT c.chunk_id AS id, c.body AS body FROM content_chunks AS c JOIN artifacts AS a ON a.project_id = c.project_id AND a.artifact_id = c.source_id "
    + "WHERE c.source_type = 'artifact' AND a.source_kind = 'file' AND a.file_sha256 IS NULL AND a.read_line_start IS NOT NULL",
  ).all();
  const update = db.prepare("UPDATE content_chunks SET body = ?, chunk_sha256 = ?, redacted = 1 WHERE chunk_id = ?");
  for (const row of rows) {
    const body = String(row.body);
    const redacted = redactUnverifiedKeyText(body);
    if (redacted !== body) update.run(redacted, createHash("sha256").update(redacted, "utf8").digest("hex"), Number(row.id));
  }
}

/** 마이그레이션 목록 — 순서가 곧 판이다. 뒤 단계는 여기 끝에 더한다. */
export const CONTEXT_STORE_MIGRATIONS: readonly ContextStoreMigration[] = Object.freeze([
  { version: 1, description: "context store foundation: projects, sessions, branches, messages, blobs, metrics (Plan 168)", statements: V1_STATEMENTS },
  { version: 2, description: "tool output artifacts (Plan 169)", statements: V2_STATEMENTS },
  { version: 3, description: "content chunks, FTS5 unicode61 + trigram indexes, line index, recall deliveries (Plan 170)", statements: V3_STATEMENTS },
  { version: 4, description: "session event journal, checkpoints, snapshot consumptions, client runs (Plan 171)", statements: V4_STATEMENTS },
  { version: 5, description: "compression blocks and their children (Plan 172)", statements: V5_STATEMENTS },
  { version: 6, description: "re-index file-source chunks made with per-chunk redaction (Plan 170 recheck 3)", statements: V6_STATEMENTS },
  { version: 7, description: "re-redact unverified partial-read file chunks in place with the one-line key-body rule (gap report #5)", statements: V7_STATEMENTS, apply: applyV7 },
]);

/** 이 앱이 아는 최신 판. */
export function latestSchemaVersion(): number {
  return CONTEXT_STORE_MIGRATIONS[CONTEXT_STORE_MIGRATIONS.length - 1]!.version;
}

export interface SchemaState {
  /** 적용된 최대 판(0 = 새 DB). */
  version: number;
  /** DB 가 요구하는 최소 판독 판(없으면 0). */
  minReaderVersion: number;
}

function tableExists(db: SqliteHandle, name: string): boolean {
  return db.prepare("SELECT 1 AS present FROM sqlite_master WHERE type = 'table' AND name = ?").get(name) !== undefined;
}

/** 지금 DB 의 스키마 판과 최소 판독 판. 쓰지 않는다. */
export function readSchemaState(db: SqliteHandle): SchemaState {
  const version = tableExists(db, "schema_migrations")
    ? Number(db.prepare("SELECT COALESCE(MAX(version), 0) AS v FROM schema_migrations").get()?.v ?? 0)
    : 0;
  const minReaderRow = tableExists(db, "store_meta")
    ? db.prepare("SELECT value FROM store_meta WHERE key = 'min_reader_version'").get()
    : undefined;
  const minReaderVersion = minReaderRow && typeof minReaderRow.value === "string" ? Number.parseInt(minReaderRow.value, 10) || 0 : 0;
  return { version, minReaderVersion };
}

/** 이 앱이 이 DB 를 열면 안 되는가(내려가기 금지, §6.3). */
export function isSchemaNewer(state: SchemaState): boolean {
  const latest = latestSchemaVersion();
  return state.version > latest || state.minReaderVersion > latest;
}

/**
 * 아직 적용하지 않은 판을 순서대로 적용한다. 각 판은 트랜잭션 하나이고, 끝에 `foreign_key_check` 0행을 확인한다.
 * 이미 최신이면 아무것도 쓰지 않는다(멱등 — V-04).
 */
export function applyMigrations(db: SqliteHandle, options: { appVersion: string; now: () => string; seedMeta?: () => Array<[string, string]> }): number[] {
  const applied: number[] = [];
  const current = readSchemaState(db).version;
  for (const migration of CONTEXT_STORE_MIGRATIONS) {
    if (migration.version <= current) continue;
    withImmediateTransaction(db, () => {
      // 같은 DB 를 동시에 연 다른 프로세스가 그 사이에 적용했을 수 있다 — 쓰기 잠금을 쥔 뒤 다시 본다.
      if (readSchemaState(db).version >= migration.version) return;
      for (const statement of migration.statements) db.exec(statement);
      migration.apply?.(db);
      db.prepare("INSERT INTO schema_migrations(version, description, applied_at, app_version) VALUES (?, ?, ?, ?)")
        .run(migration.version, migration.description, options.now(), options.appVersion);
      db.prepare("INSERT INTO store_meta(key, value) VALUES ('min_reader_version', ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .run(String(MIN_READER_VERSION));
      // 이 앱이 만든 DB 라는 표식(store_id 등)을 첫 판과 같은 트랜잭션에 — 이미 있으면 그대로 둔다.
      if (options.seedMeta) {
        const seed = db.prepare("INSERT INTO store_meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO NOTHING");
        for (const [key, value] of options.seedMeta()) seed.run(key, value);
      }
      const violations = db.prepare("PRAGMA foreign_key_check").all();
      if (violations.length > 0) throw new ContextStoreError("CORRUPT");
      applied.push(migration.version);
    });
  }
  return applied;
}
