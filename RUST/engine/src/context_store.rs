//! 컨텍스트 저장소 — 원본 `src/engine/contextStore/`.
//!
//! SQLite(rusqlite, bundled) 기반 영속 저장소. 도구 출력 · 파일 · 메시지를
//! 저장하고 FTS5 로 검색(id로 복원)한다.
//!
//! 3개 도구: `context_search`(쿼리→히트), `context_restore`(id→원본),
//! `context_status`(저장소 상태).
//!
//! DB 파일: `<storage::root>/context-store.db` (사용자 폴더).

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::Path;

/// 컨텍스트 저장소 — SQLite 연결 + 스키마.
pub struct ContextStore {
    conn: Connection,
    db_path: String,
    /// 원본 `workspaceRoot` — 노후화 판정이 파일을 다시 잰다.
    workspace_root: std::path::PathBuf,
}

/// 검색 히트 — id + 출처 + 내용 발췌.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchHit {
    pub id: String,
    pub source: String,
    pub tool_name: String,
    pub content_type: String,
    pub snippet: String,
    pub line_count: usize,
    pub rank: f64,
    /// 원본 `stale` — 파일 기반 항목만, 기록 지문과 현재 지문이 다를 때 참.
    pub stale: bool,
}

/// 설정 `contextStore.enabled` — 적지 않으면 켜짐. 저장하는 곳 · 설정 화면 · 진단이 같은 답을 쓴다.
pub fn enabled(settings_raw: &Value) -> bool {
    settings_raw["contextStore"]["enabled"].as_bool().unwrap_or(true)
}

/// 읽은 파일의 내용을 저장소에 남기는 작업 폴더인가. 하위 에이전트의 워크트리는 끝나면 사라지는 사본이라 남기지 않는다 —
/// 남기면 원래 프로젝트의 검색에 사본의 내용이 섞인다.
pub fn keeps_file_facts(cwd: &Path) -> bool {
    crate::tools::worktree_project(cwd).is_none()
}

impl ContextStore {
    /// DB 파일 경로 — 사용자 폴더의 `<storage::root>/context-store.db` (plan/12). 하위 에이전트의 워크트리에서 열면 원래
    /// 프로젝트의 것이다 — 위임마다 다시 쓰지 않을 폴더가 하나씩 쌓이지 않게.
    pub fn db_path(workspace: &Path) -> std::path::PathBuf {
        crate::storage::path(crate::tools::worktree_project(workspace).as_deref().unwrap_or(workspace), "context-store.db")
    }

    /// 이 커넥션이 연 작업공간 — plan/02 §B.2(2026-12-06) 커넥션 캐시가 "이전에 연 작업공간과
    /// 지금 요청한 작업공간이 같은지"를 확인하는 데 쓴다(다른 작업공간으로 새지 않게).
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// 내부 커넥션 — 캐시 재사용 여부를 SQLite 커넥션 생애에 묶인 상태(TEMP 테이블 등)로
    /// 검증하는 테스트용. 운영 코드에서 직접 쓰지 않는다.
    #[cfg(test)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// 저장소 열기 — 없으면 생성 + 스키마 초기화.
    pub fn open(workspace: &Path) -> Result<Self, String> {
        let path = Self::db_path(workspace);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(&path).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))
            .map_err(|e| e.to_string())?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
        Self::init_schema(&conn)?;
        let store = ContextStore {
            conn,
            db_path: path.to_string_lossy().into_owned(),
            workspace_root: workspace.to_path_buf(),
        };
        if crate::gate::prune_due(&path) {
            // 정리 실패는 저장소를 못 쓰게 만들지 않는다.
            let _ = store.prune(crate::gate::STORE_MAX_AGE, STORE_MAX_CHARS);
        }
        Ok(store)
    }

    /// CTX-09: 오래된 행과, 새것부터 세어 총 글자 수 한도를 넘는 행을 지운다(색인은 트리거가 함께 지운다).
    fn prune(&self, max_age: std::time::Duration, max_chars: u64) -> Result<(), String> {
        let cutoff = std::time::SystemTime::now()
            .checked_sub(max_age)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        self.conn
            .execute(
                "DELETE FROM contexts WHERE created_at <> '' AND CAST(created_at AS INTEGER) < ?1",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        self.conn
            .execute(
                "DELETE FROM contexts WHERE rowid IN (SELECT rowid FROM (SELECT rowid, SUM(length(content)) OVER \
                 (ORDER BY CAST(created_at AS INTEGER) DESC, rowid DESC) - length(content) AS newer FROM contexts) WHERE newer >= ?1)",
                params![i64::try_from(max_chars).unwrap_or(i64::MAX)],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 스키마 — contexts 테이블 + FTS5 색인 + 동기 트리거.
    /// qwen-code 비교조사(2026-12-05, plan/02 §3 B.2): `PRAGMA user_version`이 이미 최신이면
    /// (이 DB 파일에서 전에 한 번이라도 성공적으로 초기화됐다는 뜻) 매 `open()`마다 DDL 8개
    /// 문을 다시 실행하지 않는다 — 전부 `IF NOT EXISTS`라 다시 돌려도 틀리진 않지만, 매 도구
    /// 호출마다 여는 이 연결에서 반복 실행할 이유가 없다.
    fn init_schema(conn: &Connection) -> Result<(), String> {
        const CURRENT_SCHEMA_VERSION: i64 = 1;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if version >= CURRENT_SCHEMA_VERSION {
            return Ok(());
        }
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS contexts (
                id TEXT PRIMARY KEY,
                session_id TEXT,
                source TEXT,
                tool_name TEXT,
                content_type TEXT,
                content TEXT,
                created_at TEXT,
                file_sha256 TEXT NOT NULL DEFAULT ''
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS contexts_fts USING fts5(
                content,
                content=contexts,
                content_rowid=rowid
            );
            CREATE TRIGGER IF NOT EXISTS contexts_ai AFTER INSERT ON contexts BEGIN
                INSERT INTO contexts_fts(rowid, content) VALUES (new.rowid, new.content);
            END;
            CREATE TRIGGER IF NOT EXISTS contexts_ad AFTER DELETE ON contexts BEGIN
                INSERT INTO contexts_fts(contexts_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
            END;
            CREATE TRIGGER IF NOT EXISTS contexts_au AFTER UPDATE ON contexts BEGIN
                INSERT INTO contexts_fts(contexts_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
                INSERT INTO contexts_fts(rowid, content) VALUES (new.rowid, new.content);
            END;
            "#,
        )
        .map_err(|e| e.to_string())?;
        // 기존 저장소 — 칼럼 추가 (이미 있으면 실패, 무시).
        let _ = conn.execute_batch("ALTER TABLE contexts ADD COLUMN file_sha256 TEXT NOT NULL DEFAULT ''");
        conn.execute_batch(&format!("PRAGMA user_version = {CURRENT_SCHEMA_VERSION}"))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 내용 저장 — id 반환. `file_sha256` 은 파일 기반 행만 (원본 `file_sha256`, hex 만).
    /// 원본 `FileFactTracking` — 읽은 파일의 지문으로 저장한다 (경로 = `source_locator`).
    /// 지문 형식은 `sha256:<hex>` / `stat:<size>` — 해시가 아닌 것은 칼럼에 남기지 않는다.
    /// 긴 파일(>4000자)은 `context_index::chunk_text` 로 줄 단위 청크 분할 인덱싱해 FTS5 검색 정밀도를 높인다.
    pub fn store_file_fact(&self, path: &str, fingerprint: &str, content: &str) -> Result<String, String> {
        let sha = fingerprint.strip_prefix("sha256:").unwrap_or("");
        // plan/02 §B.2: 같은 경로·같은 SHA-256이 이미 저장돼 있고 기존 저장 길이가
        // 이번 저장될 본문 이상이면(부분 슬라이스→전체 업그레이드는 허용) DELETE+INSERT FTS5
        // 재작성을 O(1)로 건너뛴다. 긴 파일(>4000B)은 `chunk_text` 가 빈 줄/들여쓰기를 정리하므로
        // 실제 청크 합산 길이와 비교해야 재읽기 시 정상 단축된다.
        if !sha.is_empty() {
            let expected_chars: i64 = if content.len() > 4_000 {
                crate::context_index::chunk_text(content, 3_200)
                    .iter()
                    .map(|c| c.text.chars().count() as i64)
                    .sum()
            } else {
                content.chars().count() as i64
            };
            let chunk_pattern = Self::file_chunk_pattern(path);
            let existing: Option<(String, String, i64)> = self
                .conn
                .query_row(
                    "SELECT (SELECT id FROM contexts WHERE source = 'files' AND (tool_name = ?1 OR tool_name LIKE ?2 ESCAPE '\\') ORDER BY rowid ASC LIMIT 1), \
                            MIN(file_sha256), COALESCE(SUM(length(content)), 0) \
                     FROM contexts WHERE source = 'files' AND (tool_name = ?1 OR tool_name LIKE ?2 ESCAPE '\\')",
                    params![path, chunk_pattern],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .ok()
                .and_then(|(id, s, len)| Some((id?, s?, len)));
            if let Some((existing_id, existing_sha, existing_len)) = existing {
                if existing_sha == sha && existing_len >= expected_chars {
                    self.touch_file_fact(path);
                    return Ok(existing_id);
                }
            }
        }
        // 전체점검 QA(2026-12-04): 같은 파일을 다시 읽을 때마다(세션이 길어질수록 아주 흔하다) 예전엔
        // 그냥 새 행을 추가만 해서 `contexts` 테이블이 무제한으로 쌓였다 — 검색도 `id`로만 중복
        // 제거해(위 `search()`) 같은 파일의 예전 복사본들이 `top_k` 결과를 잡아먹었다. 같은 경로의
        // 기존 행(평범한 것 + 길어서 쪼갠 조각의 `<path>#L..` locator)을 먼저 지우고 최신 내용만
        // 남긴다 — "현재 상태 추적"이라는 원래 용도(`FileFactTracking`)에 맞게, 오래된 버전을
        // 검색 가능한 기록으로 남기는 설계가 아니다(조각 처리를 봐도 매번 전체를 다시 쓴다).
        self.remove_file_fact(path);
        if content.len() > 4_000 {
            let ids = self.store_chunked("", "files", path, "code", content, sha, 3_200)?;
            return ids
                .into_iter()
                .next()
                .ok_or_else(|| "no chunks produced".to_string());
        }
        self.store("", "files", path, "code", content, sha)
    }

    fn file_chunk_pattern(path: &str) -> String {
        format!(
            "{}#L%",
            path.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
    }

    /// T6: 다시 읽은 파일의 보관 시각을 새로 한다 — 나이 상한으로 지워지지 않게. 갱신마다 재색인하므로
    /// 하루보다 오래된 행만 고친다.
    fn touch_file_fact(&self, path: &str) {
        let now = crate::session::epoch_secs() as i64;
        let _ = self.conn.execute(
            "UPDATE contexts SET created_at = ?3 WHERE source = 'files' AND (tool_name = ?1 OR tool_name LIKE ?2 ESCAPE '\\') AND CAST(created_at AS INTEGER) < ?4",
            params![path, Self::file_chunk_pattern(path), now.to_string(), now - 86_400],
        );
    }

    /// `store_file_fact`가 새로 쓰기 전에 같은 경로의 기존 행을 지운다 — 평범한 저장(`tool_name
    /// == path`)과 길어서 쪼갠 조각(`tool_name == "<path>#L<시작>-L<끝>"`) 둘 다. `contexts_fts`
    /// 는 `contexts_ad` 트리거가 같이 지워 준다(수동으로 손댈 필요 없음).
    fn remove_file_fact(&self, path: &str) {
        let chunk_pattern = Self::file_chunk_pattern(path);
        let _ = self.conn.execute(
            "DELETE FROM contexts WHERE source = 'files' AND (tool_name = ?1 OR tool_name LIKE ?2 ESCAPE '\\')",
            params![path, chunk_pattern],
        );
    }

    /// 긴 텍스트를 `context_index::chunk_text` 로 분할해 줄 범위 메타와 함께 FTS5 인덱스에 저장한다.
    pub fn store_chunked(
        &self,
        session_id: &str,
        source: &str,
        tool_name: &str,
        content_type: &str,
        content: &str,
        file_sha256: &str,
        max_chars: usize,
    ) -> Result<Vec<String>, String> {
        let chunks = crate::context_index::chunk_text(content, max_chars);
        if chunks.is_empty() {
            return Ok(vec![self.store(session_id, source, tool_name, content_type, content, file_sha256)?]);
        }
        let mut ids = Vec::with_capacity(chunks.len());
        for ch in chunks {
            let locator = format!("{tool_name}#L{}-L{}", ch.line_start, ch.line_end);
            let id = self.store(session_id, source, &locator, content_type, &ch.text, file_sha256)?;
            ids.push(id);
        }
        Ok(ids)
    }

    pub fn store(
        &self,
        session_id: &str,
        source: &str,
        tool_name: &str,
        content_type: &str,
        content: &str,
        file_sha256: &str,
    ) -> Result<String, String> {
        let id = format!("art-{}", uuid::Uuid::new_v4().simple());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        self.conn
            .execute(
                "INSERT INTO contexts (id, session_id, source, tool_name, content_type, content, created_at, file_sha256) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, session_id, source, tool_name, content_type, content, now, file_sha256],
            )
            .map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// id 로 원본 복원 — `None` 이면 없음.
    pub fn retrieve(&self, id: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT content FROM contexts WHERE id = ?1",
                params![id],
                |row| row.get::<_, String>(0),
            )
            .ok()
    }

    /// FTS5 검색 — 쿼리 목록 → 히트(정렬 · 중복 제거).
    /// `allow_stale`: 원본 `filters.allowStale` — 기본 참(마크만). 거짓이면 노후화된 항목을 뺀다.
    pub fn search(
        &self,
        queries: &[String],
        top_k: usize,
        allow_stale: bool,
    ) -> Result<Vec<SearchHit>, String> {
        let top_k = top_k.clamp(1, 20);
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut hits: Vec<SearchHit> = Vec::new();
        for q in queries {
            let q = q.trim();
            if q.is_empty() {
                continue;
            }
            // FTS5 쿼리 — 원본 `FtsQueryBuilder` (토큰 이스케이프 + OR 결합).
            let fts_query = crate::context_index::build_fts_query(q).match_expr;
            if fts_query.is_empty() {
                continue;
            }
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT c.id, c.source, c.tool_name, c.content_type, c.content, rank, c.file_sha256
                     FROM contexts_fts f
                     JOIN contexts c ON c.rowid = f.rowid
                     WHERE contexts_fts MATCH ?1
                     ORDER BY rank
                     LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![fts_query, top_k as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, f64>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, source, tool_name, content_type, content, rank, file_sha256) =
                    row.map_err(|e| e.to_string())?;
                if !seen.insert(id.clone()) {
                    continue;
                }
                // 원본 `fileIsStale` — 파일 기반 청크만 (수정 시각 → 해시). 여기서는 저장된
                // 지문과 현재 지문을 비교한다 (한 검색 안에서 같은 파일은 한 번 잰다).
                let stale = if source == "files" && !file_sha256.is_empty() {
                    // 원본 `source_locator` — 파일 기반 행에는 경로를 넣는다.
                    // V-04: 4KB 초과 파일 조각의 locator(`<path>#L<시작>-L<끝>`)에서 실제 경로를 뽑는다.
                    let current = crate::tools::file_fingerprint(&self.workspace_root, strip_chunk_locator(&tool_name))
                        .unwrap_or_default();
                    // 지문 형식은 `sha256:<hex>` — 칼럼에는 hex 만 저장된다. 확인 불가도 노후화다.
                    current != format!("sha256:{file_sha256}")
                } else {
                    false
                };
                if stale && !allow_stale {
                    continue;
                }
                let line_count = content.lines().count();
                // 발췌 — 첫 200자.
                let snippet: String = content.chars().take(200).collect();
                hits.push(SearchHit {
                    id,
                    source,
                    tool_name,
                    content_type,
                    snippet,
                    line_count,
                    rank,
                    stale,
                });
            }
        }
        Ok(hits)
    }

    /// 저장소 상태 — DB 경로 + 총 행수.
    pub fn status(&self) -> Result<Value, String> {
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM contexts", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "dbPath": self.db_path,
            "total": total,
            "available": true,
        }))
    }

    /// 진단 — 총 행수 + 마지막 기록 시각(원본 `ContextStoreDoctor`).
    pub fn doctor_counts(&self) -> (u64, String) {
        let rows: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM contexts", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|v| v as u64)
            .unwrap_or(0);
        let last: String = self
            .conn
            .query_row(
                "SELECT MAX(created_at) FROM contexts",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default();
        (rows, last)
    }
}

/// 저장소가 보관하는 본문 총 글자 수 상한.
const STORE_MAX_CHARS: u64 = 200_000_000;

/// `context_restore` 한 번이 돌려주는 본문 상한(글자). 복원 결과는 출력 게이트를 거치지 않으므로
/// 여기서 크기를 정한다 — 넘으면 `nextLineStart` 로 이어 받는다.
pub const RESTORE_MAX_CHARS: usize = 20_000;

/// 보관본이 도구 결과 JSON 이면 모델이 원래 보려던 본문(여러 줄)을 꺼낸다 (`N-05`).
fn restorable_text(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    let parts: Vec<(&str, &str)> = ["content", "stdout", "stderr", "output", "text"]
        .into_iter()
        .filter_map(|key| {
            let s = value.get(key)?.as_str()?;
            (!s.is_empty()).then_some((key, s))
        })
        .collect();
    match parts.as_slice() {
        [] => serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.to_string()),
        [(_, only)] => (*only).to_string(),
        many => many
            .iter()
            .map(|(key, s)| format!("--- {key} ---\n{s}"))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// 요청한 줄 범위를 상한까지 잘라 돌려준다. 잘렸으면 이어 받을 줄 번호를 함께 싣는다.
fn restore_page(id: &str, content: &str, line_start: Option<u64>, line_end: Option<u64>) -> Value {
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = (line_start.unwrap_or(1).max(1) as usize).min(total.max(1));
    let end = line_end.map(|e| e as usize).unwrap_or(total).min(total);
    if line_start.is_none() && line_end.is_none() && content.chars().count() <= RESTORE_MAX_CHARS {
        return json!({ "id": id, "content": content, "totalLines": total, "truncated": false });
    }
    let mut body = String::new();
    let mut used = 0usize;
    let mut last = start.saturating_sub(1);
    let mut cut_line = false;
    for (offset, line) in lines.iter().take(end).skip(start.saturating_sub(1)).enumerate() {
        let len = line.chars().count() + 1;
        if used + len > RESTORE_MAX_CHARS {
            // 첫 줄부터 상한보다 길면 앞부분만이라도 돌려준다.
            if offset == 0 {
                body.extend(line.chars().take(RESTORE_MAX_CHARS));
                last = start;
                cut_line = true;
            }
            break;
        }
        if offset > 0 {
            body.push('\n');
        }
        body.push_str(line);
        used += len;
        last = start + offset;
    }
    let truncated = cut_line || last < end;
    let mut out = json!({
        "id": id,
        "content": body,
        "totalLines": total,
        "lineStart": start,
        "lineEnd": last,
        "truncated": truncated,
    });
    if last < end {
        out["nextLineStart"] = json!(last + 1);
    }
    out
}

/// `context_search` · `context_restore` · `context_status` 도구 실행.
pub fn run_tool(name: &str, input: &Value, workspace: &Path) -> (bool, Value) {
    match name {
        "context_search" => {
            let store = match ContextStore::open(workspace) {
                Ok(s) => s,
                Err(e) => return (false, json!({ "error": e })),
            };
            let queries: Vec<String> = input["queries"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            if queries.is_empty() {
                return (false, json!({ "error": "queries must not be empty" }));
            }
            let top_k = input["top_k"]
                .as_u64()
                .or_else(|| input["topK"].as_u64())
                .unwrap_or(5) as usize;
            // 원본 `filters.allowStale` — 생략하면 기본 참(마크만), 거짓이면 노후화된 항목을 뺀다.
            let allow_stale = input
                .pointer("/filters/allow_stale")
                .or_else(|| input.pointer("/filters/allowStale"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            match store.search(&queries, top_k, allow_stale) {
                Ok(hits) => (
                    true,
                    json!({
                        "hits": hits,
                        "total": hits.len(),
                    }),
                ),
                Err(e) => (false, json!({ "error": e })),
            }
        }
        "context_restore" => {
            let store = match ContextStore::open(workspace) {
                Ok(s) => s,
                Err(e) => return (false, json!({ "error": e })),
            };
            let id = input["artifact_id"]
                .as_str()
                .or_else(|| input["artifactId"].as_str())
                .unwrap_or("");
            if id.is_empty() {
                return (false, json!({ "error": "artifactId is required" }));
            }
            // 게이트가 보관한 것은 도구 결과 JSON 한 줄이다 — 본문(여러 줄)으로 되돌려야 줄 범위가 통한다.
            let retrieved = store.retrieve(id).or_else(|| {
                crate::gate::ArtifactRepository::open(workspace)
                    .get(id)
                    .ok()
                    .map(|raw| restorable_text(&raw))
            });
            match retrieved {
                Some(content) => {
                    let line_start = input["line_start"]
                        .as_u64()
                        .or_else(|| input["lineStart"].as_u64());
                    let line_end = input["line_end"]
                        .as_u64()
                        .or_else(|| input["lineEnd"].as_u64());
                    (true, restore_page(id, &content, line_start, line_end))
                }
                None => (false, json!({ "error": format!("not found: {id}") })),
            }
        }
        "context_status" => {
            let store = match ContextStore::open(workspace) {
                Ok(s) => s,
                Err(e) => return (false, json!({ "error": e })),
            };
            match store.status() {
                Ok(v) => (true, v),
                Err(e) => (false, json!({ "error": e })),
            }
        }
        _ => (false, json!({ "error": format!("unknown context tool: {name}") })),
    }
}

/// `store_chunked` 가 붙인 `#L<시작>-L<끝>` 꼬리표를 뗀 파일 경로. 꼬리표 모양이 아니면 그대로 돌려준다.
fn strip_chunk_locator(tool_name: &str) -> &str {
    match tool_name.rsplit_once("#L") {
        Some((path, range))
            if range.split_once("-L").is_some_and(|(a, b)| {
                !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
            }) =>
        {
            path
        }
        _ => tool_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-ctx-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn store_retrieve_roundtrip() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let id = store
            .store("s1", "tool", "bash", "log", "hello world\nline2", "")
            .unwrap();
        assert!(id.starts_with("art-"));
        let got = store.retrieve(&id).unwrap();
        assert_eq!(got, "hello world\nline2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-30: 하위 에이전트의 워크트리는 저장소 폴더를 새로 만들지 않고 원래 프로젝트의 것을 연다. 파일 내용은 남기지 않는다.
    #[test]
    fn a_worktree_uses_the_store_of_its_project() {
        let dir = ws();
        crate::storage::record_workspace_root(&dir);
        let worktree = crate::storage::root(&dir).join("worktrees").join("t1");
        std::fs::create_dir_all(worktree.join("sub")).unwrap();
        std::fs::write(worktree.join("a.txt"), "unique-worktree-words").unwrap();
        for cwd in [worktree.clone(), worktree.join("sub")] {
            assert_eq!(ContextStore::db_path(&cwd), ContextStore::db_path(&dir));
            assert!(!keeps_file_facts(&cwd));
        }
        assert!(keeps_file_facts(&dir));
        let settings = crate::config::Settings::default();
        let input = serde_json::json!({ "path": "a.txt" });
        let read = crate::tools::execute("read_file", &input, &worktree, crate::config::PermissionMode::WorkspaceWrite, Some(&settings));
        assert!(read.ok, "{}", read.message);
        crate::tools::ToolExecutor::new("m30").store_file_fact(&worktree, "a.txt", "sha256:x", "unique-worktree-words");
        assert!(!crate::storage::root(&worktree).join("context-store.db").exists(), "위임마다 저장소가 하나씩 생기면 안 된다");
        let found = ContextStore::open(&dir).unwrap().search(&["unique-worktree-words".to_string()], 5, true).unwrap();
        assert!(found.is_empty(), "사본의 내용이 프로젝트의 검색에 섞이면 안 된다");
        // 잘린 도구 출력의 원문도 프로젝트의 것에 보관한다.
        crate::gate::ArtifactRepository::open(&worktree.join("sub")).put("cut-output", "the whole output").unwrap();
        assert_eq!(crate::gate::ArtifactRepository::open(&dir).get("cut-output").unwrap(), "the whole output");
        assert!(!crate::storage::root(&worktree.join("sub")).join("artifacts").exists());
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// qwen-code 비교조사(2026-12-05, plan/02 §3 B.2) — 두 번째 `open()`부터는 `user_version`이
    /// 이미 최신이라 DDL을 다시 돌리지 않아야 하고, 그래도 기존처럼 정상 동작해야 한다.
    #[test]
    fn reopen_after_schema_already_initialized_skips_ddl_and_still_works() {
        let dir = ws();
        {
            let store = ContextStore::open(&dir).unwrap();
            let version: i64 = store
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 1, "첫 open 후에는 user_version이 최신으로 올라가야 한다");
            store.store("s1", "tool", "bash", "log", "first", "").unwrap();
        }
        // 완전히 새 커넥션으로 다시 연다 — init_schema가 PRAGMA user_version만 보고 DDL을 건너뛴다.
        let store2 = ContextStore::open(&dir).unwrap();
        let id2 = store2.store("s1", "tool", "bash2", "log", "second", "").unwrap();
        assert_eq!(store2.retrieve(&id2).unwrap(), "second");
        let hits = store2.search(&["first".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1, "이전 open 때 저장한 데이터도 그대로 조회돼야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ctx09_old_and_over_limit_rows_are_pruned() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let add = |body: &str| store.store("s1", "tool", "bash", "text", body, "").unwrap();
        let (old, mid, new) = (add("aaaaaaaaaa"), add("bbbbbbbbbb"), add("cccccccccc"));
        store.conn().execute("UPDATE contexts SET created_at = '1000' WHERE id = ?1", params![old]).unwrap();
        store.prune(crate::gate::STORE_MAX_AGE, 1_000).unwrap();
        assert!(store.retrieve(&old).is_none(), "rows past the age limit go");
        assert!(store.retrieve(&mid).is_some() && store.retrieve(&new).is_some());
        store.prune(crate::gate::STORE_MAX_AGE, 10).unwrap();
        assert!(store.retrieve(&mid).is_none(), "the oldest rows go first over the size limit");
        assert!(store.retrieve(&new).is_some());
        assert!(store.search(&["bbbbbbbbbb".into()], 5, true).unwrap().is_empty(), "the index follows");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T6: 같은 내용을 다시 읽으면 보관 시각을 새로 한다 — 하루 안에는 다시 쓰지 않는다(갱신마다 재색인한다).
    #[test]
    fn t6_rereading_unchanged_content_refreshes_an_old_timestamp() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let sha = format!("sha256:{}", "a".repeat(64));
        let id = store.store_file_fact("src/a.rs", &sha, "fn a() {}").unwrap();
        let created = || -> i64 {
            store.conn().query_row("SELECT CAST(created_at AS INTEGER) FROM contexts WHERE id = ?1", params![id], |r| r.get(0)).unwrap()
        };
        store.conn().execute("UPDATE contexts SET created_at = '1000'", []).unwrap();
        assert_eq!(store.store_file_fact("src/a.rs", &sha, "fn a() {}").unwrap(), id);
        assert!(created() > 1000 + 86_400, "{}", created());
        let recent = crate::session::epoch_secs() as i64 - 3_600;
        store.conn().execute("UPDATE contexts SET created_at = ?1", params![recent.to_string()]).unwrap();
        store.store_file_fact("src/a.rs", &sha, "fn a() {}").unwrap();
        assert_eq!(created(), recent, "a fresh row is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retrieve_missing_returns_none() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        assert!(store.retrieve("art-nonexistent").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 전체점검 QA(2026-12-04): 같은 파일을 여러 번 읽으면(`secondBrain.autoIndexUsedFiles`) 예전엔
    /// 매번 새 행을 추가만 해서 무제한으로 쌓였고, 검색 결과도 같은 파일의 예전 복사본들로
    /// `top_k` 가 채워졌다 — 재저장은 기존 행을 지우고 최신 것만 남겨야 한다.
    #[test]
    fn store_file_fact_replaces_the_previous_entry_for_the_same_path_instead_of_accumulating() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        for i in 0..5 {
            store.store_file_fact("notes.md", "", &format!("version {i} unique_marker_token")).unwrap();
        }
        let count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM contexts WHERE source='files' AND tool_name='notes.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "같은 경로를 5번 다시 저장해도 행이 하나만 남아야 한다");

        let hits = store.search(&["unique_marker_token".to_string()], 20, true).unwrap();
        let matching: Vec<_> = hits.iter().filter(|h| h.snippet.contains("unique_marker_token")).collect();
        assert_eq!(matching.len(), 1, "검색 결과에도 같은 파일의 중복이 남으면 안 된다: {matching:?}");
        assert!(matching[0].snippet.contains("version 4"), "최신 내용이어야 한다: {}", matching[0].snippet);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 쪼갠(긴 파일) 경로의 예전 조각들도 다시 저장할 때 같이 지워져야 한다.
    #[test]
    fn store_file_fact_replaces_chunked_entries_for_long_files_too() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let long_v1 = "alpha_unique_token\n".repeat(400); // > 4000자 — 조각 분할 경로를 탄다.
        store.store_file_fact("big.md", "", &long_v1).unwrap();
        let count_v1: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM contexts WHERE source='files' AND tool_name LIKE 'big.md%'", [], |r| r.get(0))
            .unwrap();
        assert!(count_v1 > 1, "긴 파일은 조각이 여러 개여야 한다(설정 가정 확인): {count_v1}");

        let long_v2 = "beta_unique_token\n".repeat(400);
        store.store_file_fact("big.md", "", &long_v2).unwrap();
        let rows: Vec<String> = {
            let mut stmt = store
                .conn
                .prepare("SELECT content FROM contexts WHERE source='files' AND tool_name LIKE 'big.md%'")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().filter_map(|r| r.ok()).collect()
        };
        assert!(!rows.iter().any(|c| c.contains("alpha_unique_token")), "예전 조각이 남으면 안 된다");
        assert!(rows.iter().any(|c| c.contains("beta_unique_token")), "새 조각은 있어야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_finds_content() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        store
            .store("s1", "tool", "bash", "log", "the quick brown fox", "")
            .unwrap();
        store
            .store("s1", "tool", "read_file", "code", "fn main() {}", "")
            .unwrap();
        let hits = store.search(&["quick".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("quick"));
        assert_eq!(hits[0].tool_name, "bash");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — 쿼리 토큰은 원본 규칙대로 **OR** 결합된다 (AND 가 아니다).
    /// 서로 다른 항목에 단어가 나눠 있어도 각각 히트된다.
    /// 배선 검증 — 원본 규칙: 읽은 파일의 지문이 저장되고, 파일이 바뀌면 그 히트는 노후하다.
    /// `allowStale` 은 기본 참(마크만), 거짓이면 그 히트를 뺀다 (`stalePolicy` 기본 `mark`).
    #[test]
    fn file_fact_marks_stale_hits_and_allow_stale_rejects_them() {
        let dir = ws();
        std::fs::write(dir.join("target.txt"), "needle in the file").unwrap();
        let mut ex = crate::tools::ToolExecutor::new("session:test")
            .with_settings(crate::config::Settings::default());
        let out = ex.execute(
            "read_file",
            &json!({ "path": "target.txt" }),
            &dir,
            crate::config::PermissionMode::WorkspaceWrite,
        );
        assert!(out.ok, "{}", out.message);

        let store = ContextStore::open(&dir).unwrap();
        let hits = store.search(&["needle".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1, "읽은 파일이 저장소에 들어야 한다");
        assert!(!hits[0].stale, "바뀌지 않았다 — 노후하지 않다");

        // 디스크에서 파일이 바뀌면 — 원본 `fileIsStale`: 지문이 다르면 노후.
        std::fs::write(dir.join("target.txt"), "needle in the file, edited").unwrap();
        let hits = store.search(&["needle".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].stale, "바뀐 파일 — 히트가 노후로 마크돼야 한다");
        // 기본 정책은 마크 — 히트는 남는다. allowStale:false 는 원본 `reject` 와 같은 동작.
        assert_eq!(run_tool("context_search", &json!({ "queries": ["needle"], "filters": { "allowStale": false } }), &dir).1["total"], json!(0));
        assert_eq!(run_tool("context_search", &json!({ "queries": ["needle"] }), &dir).1["total"], json!(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_joins_query_tokens_with_or() {
        let ws = ws();
        let store = ContextStore::open(&ws).unwrap();
        store
            .store("s1", "tool", "read_file", "code", "alpha only here", "")
            .unwrap();
        store
            .store("s2", "tool", "read_file", "code", "beta only here", "")
            .unwrap();
        let hits = store.search(&["alpha beta".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 2, "OR 결합이어야 한다 (AND 라면 0건)");
        // 특수 문자는 이스케이프된다 — FTS5 문법 오류로 터지지 않는다 (구문 매칭이라 히트는 0).
        let hits = store.search(&["alpha:beta".to_string()], 5, true).unwrap();
        assert!(hits.is_empty());
    }

    /// 49차 BUG-044: 저장을 끄면 읽기 · 쓰기 뒤 색인(`store_file_fact`) 어느 쪽도 파일 내용을 남기지 않는다.
    #[test]
    fn nothing_of_a_file_is_kept_when_the_store_is_off() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "kept-out needle\n").unwrap();
        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({ "contextStore": { "enabled": false } });
        let mut ex = crate::tools::ToolExecutor::new("session:test").with_settings(settings);
        let out = ex.execute("read_file", &json!({ "path": "a.txt" }), &dir, crate::config::PermissionMode::WorkspaceWrite);
        assert!(out.ok, "{}", out.message);
        // 쓰기 · 편집 뒤의 색인이 부르는 길.
        ex.store_file_fact(&dir, "a.txt", "", "kept-out needle\n");
        assert!(!ContextStore::db_path(&dir).exists(), "꺼 둔 저장소는 만들지도 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--context-store-disabled` 는 설정의 값과 상관없이 그 실행에서 저장소를 끈다.
    #[test]
    fn the_command_line_flag_switches_the_store_off_for_the_whole_run() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "kept-out needle\n").unwrap();
        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({ "contextStore": { "enabled": true } });
        let args = crate::args::CliArgs::parse(&["--context-store-disabled".to_string()]).unwrap();
        settings.apply_cli(&args);
        let mut ex = crate::tools::ToolExecutor::new("session:test").with_settings(settings);
        let out = ex.execute("read_file", &json!({ "path": "a.txt" }), &dir, crate::config::PermissionMode::WorkspaceWrite);
        assert!(out.ok, "{}", out.message);
        ex.store_file_fact(&dir, "a.txt", "", "kept-out needle\n");
        assert!(!ContextStore::db_path(&dir).exists(), "꺼 둔 실행은 저장소를 만들지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// V-04: 4KB 를 넘어 조각으로 저장된 파일도 바뀌지 않았다면 노후하지 않다(조각 locator 가 경로 확인을 깨뜨렸다).
    #[test]
    fn chunked_file_hits_are_not_stale_while_the_file_is_unchanged() {
        let dir = ws();
        let body: String = (0..400).map(|i| format!("line {i} needle filler text to make it long\n")).collect();
        assert!(body.len() > 4_000);
        std::fs::write(dir.join("big.txt"), &body).unwrap();
        let mut ex = crate::tools::ToolExecutor::new("session:test").with_settings(crate::config::Settings::default());
        let out = ex.execute("read_file", &json!({ "path": "big.txt" }), &dir, crate::config::PermissionMode::WorkspaceWrite);
        assert!(out.ok, "{}", out.message);
        let store = ContextStore::open(&dir).unwrap();
        let hits = store.search(&["needle".to_string()], 5, false).unwrap();
        assert!(!hits.is_empty(), "unchanged chunked file must stay searchable with allow_stale=false");
        assert!(hits.iter().all(|h| !h.stale));
        std::fs::write(dir.join("big.txt"), format!("{body}edited\n")).unwrap();
        assert!(store.search(&["needle".to_string()], 5, false).unwrap().is_empty(), "an edited file is stale");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_chunk_locator_only_strips_a_real_range_suffix() {
        assert_eq!(strip_chunk_locator("src/a.rs#L1-L40"), "src/a.rs");
        assert_eq!(strip_chunk_locator("src/a.rs"), "src/a.rs");
        assert_eq!(strip_chunk_locator("docs/C#L1.md"), "docs/C#L1.md");
        assert_eq!(strip_chunk_locator("a#Lx-Ly"), "a#Lx-Ly");
    }

    #[test]
    fn search_empty_query_returns_empty() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let hits = store.search(&["".to_string()], 5, true).unwrap();
        assert!(hits.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_tool_slices_lines() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let id = store
            .store("s1", "tool", "bash", "log", "l1\nl2\nl3\nl4", "")
            .unwrap();
        let (ok, v) = run_tool(
            "context_restore",
            &json!({ "artifactId": id, "lineStart": 2, "lineEnd": 3 }),
            &dir,
        );
        assert!(ok);
        assert_eq!(v["content"], "l2\nl3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-05 — 게이트가 보관한 도구 결과(JSON 한 줄)를 본문으로 되돌리고, 크면 나눠 준다.
    #[test]
    fn restore_returns_tool_output_text_in_pages() {
        let dir = ws();
        let body: String = (1..=2000).map(|i| format!("def fn_{i}(): pass  # filler\n")).collect();
        let raw = json!({ "path": "m.py", "content": body, "totalLines": 2000 }).to_string();
        crate::gate::ArtifactRepository::open(&dir).put("art-read_file-x", &raw).unwrap();

        let (ok, first) = run_tool("context_restore", &json!({ "artifactId": "art-read_file-x" }), &dir);
        assert!(ok);
        assert!(first["content"].as_str().unwrap().starts_with("def fn_1()"));
        assert_eq!(first["totalLines"], 2000);
        assert_eq!(first["truncated"], true);
        let next = first["nextLineStart"].as_u64().unwrap();
        assert!(next > 500, "한 번에 상당한 분량을 줘야 한다: {next}");

        let (_, second) = run_tool(
            "context_restore",
            &json!({ "artifactId": "art-read_file-x", "lineStart": next }),
            &dir,
        );
        assert!(second["content"].as_str().unwrap().starts_with(&format!("def fn_{next}()")));

        let (_, range) = run_tool(
            "context_restore",
            &json!({ "artifactId": "art-read_file-x", "lineStart": 1000, "lineEnd": 1002 }),
            &dir,
        );
        assert_eq!(range["content"].as_str().unwrap().lines().count(), 3);
        assert!(range["content"].as_str().unwrap().contains("fn_1001"));
        assert_eq!(range["truncated"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_reports_total() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        store.store("s1", "t", "b", "log", "a", "").unwrap();
        store.store("s1", "t", "b", "log", "b", "").unwrap();
        let (ok, v) = run_tool("context_status", &json!({}), &dir);
        assert!(ok);
        assert_eq!(v["total"], 2);
        assert!(v["available"].as_bool().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_tool_requires_queries() {
        let dir = ws();
        let (ok, v) = run_tool("context_search", &json!({ "queries": [] }), &dir);
        assert!(!ok);
        assert!(v["error"].as_str().unwrap().contains("queries"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_tool_requires_id() {
        let dir = ws();
        let (ok, v) = run_tool("context_restore", &json!({}), &dir);
        assert!(!ok);
        assert!(v["error"].as_str().unwrap().contains("artifactId"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_chunked_splits_large_file_for_fts5_search() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let mut big = String::new();
        for i in 1..=200 {
            big.push_str(&format!("line {i:03}: ordinary padding text for chunking test\n"));
        }
        big.push_str("line 201: UNIQUE_SENTINEL_TOKEN_FOR_CHUNK_SEARCH\n");
        let ids = store
            .store_chunked("s1", "files", "src/big.rs", "code", &big, "", 1200)
            .unwrap();
        assert!(ids.len() >= 3, "긴 파일은 여러 청크로 분할되어야 한다");
        let hits = store
            .search(&["UNIQUE_SENTINEL_TOKEN_FOR_CHUNK_SEARCH".into()], 5, true)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].tool_name.contains("src/big.rs#L"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_sets_busy_timeout_to_5000ms() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let timeout: i64 = store
            .conn
            .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 5_000);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_file_fact_skips_when_sha256_and_length_match_and_upgrades_on_longer() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        let body = "fn alpha() -> i32 { 42 }\nfn beta() -> i32 { 99 }\n";
        let fp = "sha256:aaa111";

        let id1 = store.store_file_fact("src/lib.rs", fp, &body[..24]).unwrap();
        // 동일 지문·동일(이하) 길이는 no-op 으로 기존 ID 반환
        let id2 = store.store_file_fact("src/lib.rs", fp, &body[..24]).unwrap();
        assert_eq!(id1, id2, "identical sha256 + length must short-circuit");

        // 동일 지문이어도 더 긴 전체 본문이 들어오면 부분 슬라이스를 업그레이드
        let id3 = store.store_file_fact("src/lib.rs", fp, body).unwrap();
        assert_ne!(id1, id3, "longer full content must upgrade partial slice");
        let id4 = store.store_file_fact("src/lib.rs", fp, body).unwrap();
        assert_eq!(id3, id4, "identical full content must short-circuit");

        // 지문이 바뀌면 다시 색인
        let id5 = store.store_file_fact("src/lib.rs", "sha256:bbb222", body).unwrap();
        assert_ne!(id3, id5, "changed sha256 must re-index");

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_file_fact_short_circuits_large_chunked_indented_file() {
        let dir = ws();
        let store = ContextStore::open(&dir).unwrap();
        // >4KB 들여쓰기 + 빈 줄이 많은 소스 파일 (chunk_text가 공백/빈 줄을 정리함)
        let mut big = String::new();
        for i in 0..160 {
            big.push_str(&format!("    fn helper_{i:03}() -> usize {{ {i} + 1 }}\n\n"));
        }
        assert!(big.len() > 4_000);
        let fp = "sha256:bigchunk123";
        let id1 = store.store_file_fact("src/big.rs", fp, &big).unwrap();
        let id2 = store.store_file_fact("src/big.rs", fp, &big).unwrap();
        assert_eq!(id1, id2, "identical >4KB chunked file must short-circuit without FTS5 rewrite");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
