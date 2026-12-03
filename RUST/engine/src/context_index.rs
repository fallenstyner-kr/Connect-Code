//! 컨텍스트 인덱싱 — 원본 `src/engine/contextStore/` 의 `Chunker`/`FtsQueryBuilder` 핵심.
//!
//! `context_store.rs`(SQLite FTS5) 로 저장하기 전:
//! - `Chunker` — 긴 텍스트를 **줄 단위 청크**로 나눈다(한 청크 `max_chars` 초과 안 함,
//!   한 줄이 `max_chars` 를 넘으면 그 줄을 자른다). `line_start`/`line_end` 추적.
//! - `FtsQueryBuilder` — FTS5 쿼리 문자열을 **안전하게** 만든다(인칭 이스케이프,
//!   토큰 결합). `context_search` 가 `contexts_fts` 에 넣는 쿼리.
//!
//! 원본의 `ContextIndexer`/`IndexBatchWriter`/`FolderIndexer`/`CompressionLedger`/
//! `SummaryQualityGate`/`ProtectionSet`/`RangeSelector`/`BlockRender`/`LedgerRedaction`/
//! `StoredContentPrivacy`/`FileFactTracking`/`ResumePlanCheck`/`RuleExtractor`/
//! `EventSignals` 는 재구현하지 않는다(청크·FTS 쿼리 핵심만 — 외부 의존성 없음).

/// 한 청크 — 원본 `Chunker` 의 출력.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Chunk {
    /// 청크 본문.
    pub text: String,
    /// 원본에서의 시작 줄(1-based).
    pub line_start: usize,
    /// 원본에서의 끝 줄(1-based, 포함).
    pub line_end: usize,
}

/// 텍스트 청크 나눈다 — 원본 `Chunker`.
///
/// - 줄 단위로 모아서 `max_chars` 를 넘지 않는 청크로 묶는다.
/// - 한 줄이 `max_chars` 를 넘으면 그 줄을 `max_chars` 단위로 자른다(단어 경계 우선).
/// - 빈 줄은 건너뛴다(빈 청크 안 만듦).
pub fn chunk_text(text: &str, max_chars: usize) -> Vec<Chunk> {
    let max_chars = max_chars.max(1);
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut cur = String::new();
    let mut cur_start: Option<usize> = None;
    let mut cur_end: Option<usize> = None;

    let flush = |chunks: &mut Vec<Chunk>,
                 cur: &mut String,
                 cur_start: &mut Option<usize>,
                 cur_end: &mut Option<usize>| {
        if !cur.is_empty() {
            chunks.push(Chunk {
                text: std::mem::take(cur),
                line_start: cur_start.unwrap_or(1),
                line_end: cur_end.unwrap_or(1),
            });
        }
    };

    for (idx, line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        // 한 줄이 max_chars 를 넘으면 자른다.
        let pieces = split_long_line(line, max_chars);
        for (pi, piece) in pieces.iter().enumerate() {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            // 현재 청크에 넣으면 초과하는가.
            let would_be = if cur.is_empty() {
                piece.len()
            } else {
                cur.len() + 1 + piece.len() // ' ' 구분.
            };
            if would_be > max_chars && !cur.is_empty() {
                flush(&mut chunks, &mut cur, &mut cur_start, &mut cur_end);
            }
            if cur.is_empty() {
                cur_start = Some(line_no);
            }
            cur_end = Some(line_no);
            if cur.is_empty() {
                cur.push_str(piece);
            } else {
                cur.push(' ');
                cur.push_str(piece);
            }
            let _ = pi;
        }
    }
    flush(&mut chunks, &mut cur, &mut cur_start, &mut cur_end);
    chunks
}

/// 긴 줄을 `max_chars` 단위로 자른다 — 단어 경계 우선, 그 다음 강제.
fn split_long_line(line: &str, max_chars: usize) -> Vec<String> {
    if line.len() <= max_chars {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut rest = line;
    while rest.len() > max_chars {
        // max_chars 안의 마지막 공백에서 자른다.
        let space_cut = rest
            .char_indices()
            .take_while(|(i, _)| *i < max_chars)
            .filter(|(_, c)| *c == ' ')
            .last()
            .map(|(i, _)| i);
        // 공백이 없으면(한글처럼 띄어쓰기 없이 긴 구간) `max_chars` 를 그대로 자르는 자리로
        // 썼는데, 그 바이트 위치가 멀티바이트 글자 중간이면 패닉한다(실사용 보고,
        // 2026-12-03). `p11_runtime.rs` 등과 같은 관례로 글자 경계로 내리고, 내린 결과가
        // 0이면(첫 글자 자체가 max_chars 보다 크다) 그 글자 하나는 통과시켜 무한 루프를 막는다.
        let cut = match space_cut {
            Some(c) if c >= 1 => c,
            _ => {
                let mut e = max_chars.min(rest.len());
                while e > 0 && !rest.is_char_boundary(e) {
                    e -= 1;
                }
                if e == 0 {
                    rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1)
                } else {
                    e
                }
            }
        };
        let (head, tail) = rest.split_at(cut);
        out.push(head.trim().to_string());
        rest = tail.trim_start();
    }
    if !rest.trim().is_empty() {
        out.push(rest.trim().to_string());
    }
    out
}

/// FTS5 쿼리 — 원본 `FtsQueryBuilder`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FtsQuery {
    /// FTS5 MATCH 문자열.
    pub match_expr: String,
    /// 토큰 목록.
    pub tokens: Vec<String>,
}

/// FTS5 쿼리를 만든다 — 원본 `FtsQueryBuilder.build`.
///
/// - 토큰을 공백으로 나눈 뒤 **인칭을 이스케이프**한다(FTS5 문법 오류 방지).
/// - 토큰은 `OR` 으로 결합(어느 토큰만 일치해도 히트 — 원본의 loose 매칭).
/// - 빈 쿼리(토큰 0개) 는 `match_expr` 이 비어 있다(호출부가 검색 안 함).
pub fn build_fts_query(text: &str) -> FtsQuery {
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && !c.is_ascii_alphabetic()))
        .filter(|t| !t.is_empty())
        .map(|t| escape_fts_token(t))
        .collect();
    let match_expr = tokens.join(" OR ");
    FtsQuery {
        match_expr,
        tokens,
    }
}

/// 한 토큰을 FTS5 로 이스케이프 — `"` 로 감싸고 내부 `"` 는 `""` 로.
fn escape_fts_token(t: &str) -> String {
    format!("\"{}\"", t.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_splits_by_lines_within_limit() {
        let text = "a\nb\nc\nd";
        let chunks = chunk_text(text, 4);
        // "a b" (3) · "c d" (3) — 4 안.
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text, "a b");
        assert_eq!(chunks[0].line_start, 1);
        assert_eq!(chunks[0].line_end, 2);
        assert_eq!(chunks[1].text, "c d");
        assert_eq!(chunks[1].line_start, 3);
        assert_eq!(chunks[1].line_end, 4);
    }

    #[test]
    fn chunk_empty_and_short() {
        assert!(chunk_text("", 10).is_empty());
        assert!(chunk_text("   \n  ", 10).is_empty());
        let c = chunk_text("hello", 10);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].text, "hello");
    }

    #[test]
    fn chunk_long_line_is_split() {
        // 한 줄이 max_chars 초과 — 단어 경계로 자름.
        let text = "aa bb cc dd ee ff";
        let chunks = chunk_text(text, 8);
        for c in &chunks {
            assert!(c.text.len() <= 8, "chunk too long: {:?}", c.text);
        }
        // 모든 단어 보존(공백 제외).
        let joined: String = chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(joined.contains("aa") && joined.contains("ff"));
    }

    /// 실사용 재현(2026-12-03): 한글처럼 띄어쓰기 없이 길게 이어진 멀티바이트 글줄은
    /// `max_chars` 안에 공백이 없어 강제 절단으로 빠지는데, 고치기 전에는 그 바이트 위치가
    /// 글자 중간이면 `byte index … is not a char boundary` 로 패닉했다.
    #[test]
    fn chunk_long_korean_line_without_spaces_does_not_panic_on_a_utf8_boundary() {
        let text = "가".repeat(500); // 공백 없음, 500*3=1500 바이트.
        let chunks = chunk_text(text.as_str(), 37); // 37 은 "가"(3바이트) 경계가 아니다.
        assert!(!chunks.is_empty());
        for c in &chunks {
            assert!(c.text.chars().all(|ch| ch == '가'));
        }
        let joined: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn fts_query_escapes_and_joins() {
        let q = build_fts_query("hello world");
        assert_eq!(q.tokens, vec!["\"hello\"", "\"world\""]);
        assert_eq!(q.match_expr, "\"hello\" OR \"world\"");
        // 인칭 이스케이프 — 인칭이 토큰 내부에 있으면 `""` 로.
        let q2 = build_fts_query("say\"hi\"now");
        assert!(q2.match_expr.contains("\"\"hi\"\""));
        // 빈 쿼리.
        let q3 = build_fts_query("   ");
        assert_eq!(q3.match_expr, "");
        assert!(q3.tokens.is_empty());
    }
}
