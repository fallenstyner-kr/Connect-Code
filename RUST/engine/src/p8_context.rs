//! P8 contextStore — 원본 `src/engine/contextStore` 의 미구현 4종 핵심.
//!
//! - **EventSignals** — 도구 결과에서 저널 신호 키(`commandKey`·`toolKey`·서명).
//! - **RuleExtractor** — 사용자 턴 글에서 규칙 문장 추출.
//! - **StoredContentPrivacy** — 저장 원문 읽기 시 비밀 판정(safe/restricted/unreviewable).
//! - **CompressionLedger / BlockRender** — 압축 블록(티어·상태) + 렌더(머리·접기).
//! - **ContextIndexer / IndexBatchWriter / FolderIndexer** — 청크 지문 + 배치 + 폴더 목록.
//!
//! 원본의 SQLite·worker·AbortSignal·외부 파이프라인은 재구현하지 않는다 — 순수·결정적 핵심만.
//! 기존 `stable::stable_stringify`·`exec_log::redact_secrets`·`context_index::chunk_text` 를 재사용.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

// ================================================================ EventSignals

/// sha256 hex — 원본 `sha256Hex`.
pub fn sha256_hex(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 따옴표 밖 연속 공백만 하나로 접는다 — 원본 `collapseUnquotedWhitespace`.
pub fn collapse_unquoted_whitespace(command: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut pending_space = false;
    for ch in command.trim().chars() {
        if let Some(q) = quote {
            out.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        if ch == '"' || ch == '\'' || ch == '`' {
            quote = Some(ch);
        }
        out.push(ch);
    }
    out
}

/// `cmd:<정규 명령>` — 비밀 값은 가린다. 512자 상한 — 원본 `commandKey`.
pub fn command_key(command: &str) -> String {
    let redacted = crate::exec_log::redact_secrets(command);
    let collapsed = collapse_unquoted_whitespace(&redacted);
    let truncated: String = collapsed.chars().take(512).collect();
    format!("cmd:{truncated}")
}

/// `tool:<이름>:<안정 JSON 입력 해시 16 hex>` — 원본 `toolKey`.
pub fn tool_key(tool_name: &str, input: &Value) -> String {
    let serialized = crate::stable::stable_stringify(input);
    let hash = sha256_hex(&serialized);
    format!("tool:{}:{}", tool_name.chars().take(64).collect::<String>(), &hash[..16])
}

/// `test:<러너>:<식별자>` — 원본 `testSignature`.
pub fn test_signature(runner: &str, identifier: &str) -> String {
    format!("test:{}:{}", if runner.is_empty() { "unknown" } else { runner }, identifier)
}

/// `compile:<도구>:<대상>:<코드>` — 원본 `compileSignature`.
pub fn compile_signature(tool: &str, target: &str, code: &str) -> String {
    format!("compile:{tool}:{target}:{code}")
}

// ================================================================ RuleExtractor

/// 추출된 규칙 — 원본 `ExtractedRule`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ExtractedRule {
    pub text: String,
    pub span_start: usize,
    pub span_end: usize,
    pub normalized_hash: String,
}

/// 문장 분할 — 원본 `splitSentences`(구분자 `. ! ? 。` + 줄바꿈).
fn split_sentences(text: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, '.' | '!' | '?' | '。' | '\n') {
            let end = i + 1;
            let s: String = chars[start..end].iter().collect::<String>().trim().to_string();
            if !s.is_empty() {
                // 바이트 좌표 — char 인덱스 → 바이트 오프셋.
                let bstart = chars[..start].iter().map(|c| c.len_utf8()).sum();
                let bend = chars[..end].iter().map(|c| c.len_utf8()).sum();
                out.push((s, bstart, bend));
            }
            start = end;
        }
    }
    let s: String = chars[start..].iter().collect::<String>().trim().to_string();
    if !s.is_empty() {
        let bstart = chars[..start].iter().map(|c| c.len_utf8()).sum();
        let bend = text.len();
        out.push((s, bstart, bend));
    }
    out
}

/// 규칙 문장 판정 — 원본 `isRuleSentence`(지시·제약 키워드).
fn is_rule_sentence(text: &str) -> bool {
    let t = text.to_lowercase();
    const KEYWORDS: [&str; 12] = [
        "always", "never", "must", "should", "don't", "dont", "do not", "prefer", "avoid",
        "use ", "always use", "rule",
    ];
    KEYWORDS.iter().any(|k| t.contains(k))
}

/// 정규화 해시 — 원본 `normalizedRuleHash`(공백 압축·소문자).
fn normalized_rule_hash(text: &str) -> String {
    let norm: String = text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    sha256_hex(&norm)
}

/// 규칙 문장 추출 — 원본 `extractRules`. 64KiB 상한.
pub fn extract_rules(text: &str, max_scan_chars: usize) -> Vec<ExtractedRule> {
    let source: String = text.chars().take(max_scan_chars).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (sentence, bstart, bend) in split_sentences(&source) {
        if !is_rule_sentence(&sentence) {
            continue;
        }
        let hash = normalized_rule_hash(&sentence);
        if !seen.insert(hash.clone()) {
            continue;
        }
        out.push(ExtractedRule {
            text: sentence,
            span_start: bstart,
            span_end: bend,
            normalized_hash: hash,
        });
    }
    out
}

// ================================================================ StoredContentPrivacy

/// 저장 원문 비밀 판정 — 원본 `StoredPrivacyVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StoredPrivacyVerdict {
    Safe,
    Restricted,
    Unreviewable,
}

/// 프로그램의 정확한 인용 마스킹 표식만 정규화 — 원본 `canonicalMask`.
pub fn canonical_mask(text: &str) -> String {
    text.replace("\"[REDACTED]\"", "[REDACTED]")
        .replace("'[REDACTED]'", "[REDACTED]")
}

/// 저장 원문 판정 — 원본 `inspectStoredContent`(단순화).
/// 비밀 패턴이 있으면 `restricted`, 너무 길어(256KiB) 검토 불가하면 `unreviewable`, 아니면 `safe`.
pub fn inspect_stored_content(text: &str) -> StoredPrivacyVerdict {
    const LINE_LIMIT: usize = 256 * 1024;
    if text.len() > LINE_LIMIT {
        return StoredPrivacyVerdict::Unreviewable;
    }
    // redact_secrets 가 바꾸면(비밀 감지) restricted.
    let redacted = crate::exec_log::redact_secrets(text);
    if redacted != text {
        StoredPrivacyVerdict::Restricted
    } else {
        StoredPrivacyVerdict::Safe
    }
}

// ================================================================ CompressionLedger / BlockRender

/// 압축 티어 — 원본 `CompressionTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CompressionTier(pub u8);

/// 블록 상태 — 원본 `BlockStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockStatus {
    Pending,
    Active,
    Superseded,
    Rejected,
    Orphaned,
}

/// 압축 블록 — 원본 `CompressionBlock`(핵심).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct CompressionBlock {
    pub id: String,
    pub tier: u8,
    pub status: BlockStatus,
    pub range_start_seq: u32,
    pub range_end_seq: u32,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub children: Vec<String>,
}

/// 블록 머리 — 원본 `blockHeader`.
pub fn block_header(block: &CompressionBlock) -> String {
    format!(
        "[{} · T{} · messages {}–{}]",
        block.id, block.tier, block.range_start_seq, block.range_end_seq
    )
}

/// 접힌 줄 — 원본 `blockFoldedLine`.
pub fn block_folded_line(label: &str, count: usize, block_id: &str, restore_visible: bool) -> String {
    if restore_visible {
        format!(
            "{label}: {count} more — full list: context_restore({{\"blockId\":\"{block_id}\"}})"
        )
    } else {
        format!("{count} more items omitted (kept in the context store)")
    }
}

/// 렌더 구조 흉내 방지 — 원본 `escapeText`(펜스·줄바꿈).
pub fn escape_text(text: &str) -> String {
    text.replace("```", "​```")
        .split('\n')
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 블록 렌더 — 원본 `renderBlock`(머리 + 요약 + 자식).
pub fn render_block(block: &CompressionBlock, restore_visible: bool) -> String {
    let mut out = block_header(block).to_string();
    out.push('\n');
    if !block.summary.is_empty() {
        out.push_str(&escape_text(&block.summary));
        out.push('\n');
    }
    if block.children.len() > 3 {
        out.push_str(&block_folded_line(
            "messages",
            block.children.len() - 3,
            &block.id,
            restore_visible,
        ));
        out.push('\n');
    }
    out
}

/// 소스 다이제스트 — 원본 `sourceDigestOf`(자식 id+hash).
pub fn source_digest_of(children: &[(String, String)]) -> String {
    let joined: String = children
        .iter()
        .map(|(id, hash)| format!("{id}:{hash}"))
        .collect::<Vec<_>>()
        .join(",");
    sha256_hex(&joined)
}

/// 요약 다이제스트 — 원본 `summaryDigestOf`.
pub fn summary_digest_of(summary: &str, children: &[String]) -> String {
    let joined = format!("{summary}|{}", children.join(","));
    sha256_hex(&joined)
}

// ================================================================ ContextIndexer / IndexBatchWriter / FolderIndexer

/// 청크 지문 — 원본 `chunkSha256`.
pub fn chunk_sha256(body: &str) -> String {
    sha256_hex(body)
}

/// 인덱스 배치 — 원본 `IndexBatchWriter` 의 배치 단위.
#[derive(Debug, Clone, serde::Serialize)]
pub struct IndexBatch {
    pub project_id: String,
    #[serde(default)]
    pub chunks: Vec<IndexChunk>,
}

/// 배치 청크 — 원본 청크 기록(핵심).
#[derive(Debug, Clone, serde::Serialize)]
pub struct IndexChunk {
    pub source_type: String,
    pub source_id: String,
    pub sha256: String,
    pub char_count: usize,
}

impl IndexBatch {
    pub fn new(project_id: &str) -> Self {
        IndexBatch {
            project_id: project_id.to_string(),
            chunks: Vec::new(),
        }
    }

    /// 청크 추가 — `sha256` 지문.
    pub fn add(&mut self, source_type: &str, source_id: &str, body: &str) {
        self.chunks.push(IndexChunk {
            source_type: source_type.to_string(),
            source_id: source_id.to_string(),
            sha256: chunk_sha256(body),
            char_count: body.chars().count(),
        });
    }

    /// 배치 크기 — 청크 수.
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }
}

/// 폴더 스킵 사유 — 원본 `FolderSkipReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderSkipReason {
    IgnoredDir,
    TooLarge,
    Binary,
    OutsideWorkspace,
}

/// 폴더 인덱스 항목 — 원본 `FolderIndexResult`(핵심).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FolderFile {
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub skip: Option<FolderSkipReason>,
}

/// 인덱싱 가능한 파일 목록 — 원본 `listIndexableFiles`(단순화).
/// `root` 를 재귀 탐색, 무시 디렉터리·과대 파일은 스킵 사유로 기록.
pub fn list_indexable_files(root: &Path, max_file_bytes: u64) -> Vec<FolderFile> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    const IGNORED: [&str; 6] = [".git", "node_modules", "target", "dist", ".connect-code", ".omc"];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if IGNORED.iter().any(|i| *i == name) {
                    out.push(FolderFile {
                        path: path.to_string_lossy().to_string(),
                        size: 0,
                        skip: Some(FolderSkipReason::IgnoredDir),
                    });
                    continue;
                }
                stack.push(path);
            } else if let Ok(meta) = e.metadata() {
                let size = meta.len();
                let skip = if size > max_file_bytes {
                    Some(FolderSkipReason::TooLarge)
                } else {
                    None
                };
                out.push(FolderFile {
                    path: path.to_string_lossy().to_string(),
                    size,
                    skip,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_known() {
        // "abc" 의 sha256.
        assert_eq!(
            &sha256_hex("abc")[..16],
            "ba7816bf8f01cfea"
        );
    }

    #[test]
    fn collapse_unquoted_whitespace_works() {
        assert_eq!(collapse_unquoted_whitespace("a   b  c"), "a b c");
        // 따옴표 안은 그대로.
        assert_eq!(collapse_unquoted_whitespace("echo   \"a  b\"   c"), "echo \"a  b\" c");
    }

    #[test]
    fn command_key_redacts_and_caps() {
        let k = command_key("curl https://x -H 'Authorization: Bearer sk-1234567890'");
        assert!(k.starts_with("cmd:"));
        assert!(!k.contains("sk-1234567890"));
        // 512자 상한.
        let long = "a".repeat(600);
        assert!(command_key(&long).len() <= 4 + 512);
    }

    #[test]
    fn tool_key_stable_hash() {
        let a = tool_key("bash", &serde_json::json!({"cmd": "ls"}));
        let b = tool_key("bash", &serde_json::json!({"cmd": "ls"}));
        assert_eq!(a, b);
        assert!(a.starts_with("tool:bash:"));
        assert_eq!(a.len(), "tool:bash:".len() + 16);
    }

    #[test]
    fn signatures() {
        assert_eq!(test_signature("cargo", "foo::bar"), "test:cargo:foo::bar");
        assert_eq!(test_signature("", "x"), "test:unknown:x");
        assert_eq!(compile_signature("rustc", "main.rs", "E0308"), "compile:rustc:main.rs:E0308");
    }

    #[test]
    fn extract_rules_finds_rule_sentences() {
        let text = "Always use tabs. This is a normal sentence. Never use semicolons.";
        let rules = extract_rules(text, 64 * 1024);
        assert!(rules.iter().any(|r| r.text.contains("Always use tabs")));
        assert!(rules.iter().any(|r| r.text.contains("Never use semicolons")));
        // 일반 문장은 아님.
        assert!(!rules.iter().any(|r| r.text.contains("normal sentence")));
    }

    #[test]
    fn extract_rules_dedupes() {
        let text = "Always use tabs. Always use tabs.";
        let rules = extract_rules(text, 64 * 1024);
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn stored_privacy_verdicts() {
        assert_eq!(inspect_stored_content("hello world"), StoredPrivacyVerdict::Safe);
        assert_eq!(
            inspect_stored_content("apiKey: sk-1234567890abcdef"),
            StoredPrivacyVerdict::Restricted
        );
        assert_eq!(
            inspect_stored_content(&"x".repeat(300 * 1024)),
            StoredPrivacyVerdict::Unreviewable
        );
    }

    #[test]
    fn canonical_mask_normalizes() {
        assert_eq!(canonical_mask("\"[REDACTED]\""), "[REDACTED]");
        assert_eq!(canonical_mask("'[REDACTED]'"), "[REDACTED]");
        // 일반 텍스트는 그대로.
        assert_eq!(canonical_mask("hello"), "hello");
    }

    #[test]
    fn block_header_and_render() {
        let block = CompressionBlock {
            id: "blk_1".into(),
            tier: 2,
            status: BlockStatus::Active,
            range_start_seq: 31,
            range_end_seq: 210,
            summary: "did X".into(),
            children: (0..5).map(|i| format!("m{i}")).collect(),
        };
        assert_eq!(block_header(&block), "[blk_1 · T2 · messages 31–210]");
        let r = render_block(&block, true);
        assert!(r.contains("[blk_1 · T2 · messages 31–210]"));
        assert!(r.contains("did X"));
        // 5자식 > 3 — 접힌 줄.
        assert!(r.contains("2 more"));
    }

    #[test]
    fn digests_stable() {
        let children = vec![("m1".into(), "h1".into()), ("m2".into(), "h2".into())];
        let d1 = source_digest_of(&children);
        let d2 = source_digest_of(&children);
        assert_eq!(d1, d2);
        assert_eq!(d1.len(), 64);
        let s1 = summary_digest_of("summary", &["m1".into()]);
        assert_eq!(s1.len(), 64);
    }

    #[test]
    fn index_batch_adds_chunks() {
        let mut b = IndexBatch::new("proj-1");
        b.add("message", "m1", "hello");
        b.add("artifact", "a1", "world");
        assert_eq!(b.len(), 2);
        assert!(!b.is_empty());
        // 지문 — 같은 내용 같은 해시.
        assert_eq!(b.chunks[0].sha256, chunk_sha256("hello"));
    }

    #[test]
    fn list_indexable_files_skips_ignored() {
        let root = std::env::temp_dir().join(format!("connect-folder-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(root.join(".git"));
        let _ = std::fs::create_dir_all(root.join("src"));
        std::fs::write(root.join("src").join("a.rs"), "fn main(){}").unwrap();
        let files = list_indexable_files(&root, 1024 * 1024);
        // .git 디렉터리 — IgnoredDir.
        assert!(files.iter().any(|f| f.skip == Some(FolderSkipReason::IgnoredDir)));
        // src/a.rs — 스킵 없음.
        assert!(files.iter().any(|f| f.path.ends_with("a.rs") && f.skip.is_none()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_indexable_files_skips_too_large() {
        let root = std::env::temp_dir().join(format!("connect-folder2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        std::fs::write(root.join("big.bin"), "x".repeat(2048)).unwrap();
        let files = list_indexable_files(&root, 1024); // 1KiB 상한.
        assert!(files.iter().any(|f| f.path.ends_with("big.bin") && f.skip == Some(FolderSkipReason::TooLarge)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
