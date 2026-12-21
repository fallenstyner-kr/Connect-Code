//! OpenKbCompiler — 원본 `src/engine/runtime/OpenKbCompiler` 의 순수 핵심.
//!
//! - **build_entity_body** — 엔티티 본문 구성(별칭 + 출처, 중복 제거).
//! - **section_bullets** — heading 아래 bullet 항목(길이 제한 없음).
//! - **extract_bullet_section** — heading 아래 bullet 항목(4단어 이하 짧은 구).
//! - **unique_case_insensitive** — 대소문자 무시 중복 제거(첫 발견 순서 유지).
//! - **CompileDiagnosticOutcome** — 컴파일 진단 결과(5종).
//!
//! 원본의 LLM 컴파일 파이프라인·프로바이더 호출·외부 문서 의존은 재구현하지 않는다 —
//! 순수·결정적 본문 구성·파싱 함수만.

use crate::context_index;

/// 컴파일 진단 결과 — 원본 `CompileDiagnosticOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompileDiagnosticOutcome {
    Disabled,
    NoPending,
    ProviderUnavailable,
    NoSecrets,
    Completed,
}

impl CompileDiagnosticOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            CompileDiagnosticOutcome::Disabled => "disabled",
            CompileDiagnosticOutcome::NoPending => "no-pending",
            CompileDiagnosticOutcome::ProviderUnavailable => "provider-unavailable",
            CompileDiagnosticOutcome::NoSecrets => "no-secrets",
            CompileDiagnosticOutcome::Completed => "completed",
        }
    }
}

/// 대소문자 무시 중복 제거 — 원본 `uniqueCaseInsensitive`.
/// 첫 발견 casing·순서 유지, 빈 문자열 제외.
pub fn unique_case_insensitive(values: &[String]) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for v in values {
        let key = v.trim().to_lowercase();
        if key.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(v.trim().to_string());
    }
    out
}

/// heading 아래 bullet 항목 — 원본 `sectionBullets`(길이 제한 없음).
/// `heading_re` 는 시작 heading, 다음 `## ` heading 까지.
pub fn section_bullets(markdown: &str, heading_prefix: &str) -> Vec<String> {
    // heading 라인 찾기 — "## " + prefix (앞에 `#` 개수 2개).
    let lines: Vec<&str> = markdown.lines().collect();
    let mut start: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") && trimmed[3..].starts_with(heading_prefix) {
            start = Some(i);
            break;
        }
    }
    let Some(start) = start else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for line in &lines[start + 1..] {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") {
            break; // 다음 heading.
        }
        // bullet: "- " 또는 "* ".
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let text = rest.trim();
            if !text.is_empty() {
                items.push(text.to_string());
            }
        }
    }
    items
}

/// heading 아래 짧은 bullet(4단어 이하) — 원본 `extractBulletSection`.
/// `#`·`*`·`` ` ``·`[`·`]` 제거 후 4단어 이하만.
pub fn extract_bullet_section(markdown: &str, heading_prefix: &str) -> Vec<String> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut start: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") && trimmed[3..].starts_with(heading_prefix) {
            start = Some(i);
            break;
        }
    }
    let Some(start) = start else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for line in &lines[start + 1..] {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            // markdown 장식 제거.
            let topic: String = rest
                .chars()
                .filter(|c| !matches!(c, '#' | '*' | '`' | '[' | ']'))
                .collect::<String>()
                .trim()
                .to_string();
            if !topic.is_empty() && topic.split_whitespace().count() <= 4 {
                items.push(topic);
            }
        }
    }
    items
}

/// LLM 컴파일 결과 — 원본 `CompileResult`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompileResult {
    pub entity_id: String,
    pub title: String,
    pub body: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub status: String, // "compiled" | "skipped" | "error"
    pub error: Option<String>,
    #[serde(default)]
    pub chunks: usize,
}

/// OpenKbCompiler — 원본 `OpenKbCompiler`(LLM 컴파일 파이프라인).
///
/// 1. 원시 노트 수집
/// 2. LLM 을 통한 엔티티 추출
/// 3. 엔티티 본문 구성(build_entity_body)
/// 4. 지식 그래프 저장
pub struct OpenKbCompiler {
    provider: Option<String>,
    model: Option<String>,
}

impl OpenKbCompiler {
    pub fn new(provider: Option<&str>, model: Option<&str>) -> Self {
        OpenKbCompiler {
            provider: provider.map(|s| s.to_string()),
            model: model.map(|s| s.to_string()),
        }
    }

    /// LLM 을 통한 엔티티 추출 — 원본 `extractEntities`.
    /// 원시 텍스트에서 엔티티(개념·별칭·태그)를 추출.
    /// 실제 구현은 LLM 호출, 여기서는 규칙 기반 추출.
    pub fn extract_entities(&self, raw_text: &str) -> Vec<CompileResult> {
        self.extract_entities_from(raw_text, None)
    }

    /// `extract_entities` 와 같되, 출처(raw) 노트 id 를 알면 그것을 provenance 에 적는다(B-5).
    pub fn extract_entities_from(&self, raw_text: &str, raw_id: Option<&str>) -> Vec<CompileResult> {
        // 규칙 기반 엔티티 추출(실제 LLM 호출 대신).
        // 헤딩(# ...)을 엔티티 제목으로, 아래 bullet 을 내용으로.
        let lines: Vec<&str> = raw_text.lines().collect();
        let mut entities = Vec::new();
        let mut current_title: Option<String> = None;
        let mut current_lines: Vec<String> = Vec::new();

        for line in &lines {
            let trimmed = line.trim();
            if trimmed.starts_with("# ") && !trimmed.starts_with("## ") {
                // 새 엔티티.
                if let Some(title) = current_title.take() {
                    let body = current_lines.join("\n");
                    if !body.is_empty() {
                        entities.push(self.compile_entity(&title, &body, raw_id));
                    }
                }
                current_title = Some(trimmed[2..].to_string());
                current_lines.clear();
            } else if current_title.is_some() {
                current_lines.push(line.to_string());
            }
        }
        // 마지막 엔티티.
        if let Some(title) = current_title.take() {
            let body = current_lines.join("\n");
            if !body.is_empty() {
                entities.push(self.compile_entity(&title, &body, raw_id));
            }
        }
        entities
    }

    /// 단일 엔티티 컴파일 — 원본 `compileEntity`.
    fn compile_entity(&self, title: &str, body: &str, raw_id: Option<&str>) -> CompileResult {
        // 별칭 추출.
        let aliases = extract_bullet_section(body, "별칭");
        // 태그 추출.
        let tags = extract_bullet_section(body, "태그");
        // 엔티티 ID — 제목의 slug.
        let mut entity_id = title
            .to_lowercase()
            .replace(' ', "-")
            .replace(|c: char| !c.is_alphanumeric() && c != '-', "");
        // B-5: 기호뿐인 제목은 slug 가 비어 `.md` 한 파일에 서로 덮어썼다 — 제목의 해시로 대체한다.
        if entity_id.trim_matches('-').is_empty() {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            title.hash(&mut h);
            entity_id = format!("entity-{:08x}", h.finish() as u32);
        }
        // 본문 구성 — 원본 내용 포함.
        let (compiled_body, compiled_aliases) =
            build_entity_body(None, title, raw_id.unwrap_or(&entity_id), &aliases);
        let full_body = format!("{}\n\n{}", compiled_body, body.trim());
        // 큰 본문을 청크로 나누어 FTS5 인덱싱을 준비 — 원본 `Chunker`.
        let chunks = context_index::chunk_text(&full_body, 2000);
        CompileResult {
            entity_id,
            title: title.to_string(),
            body: full_body,
            aliases: compiled_aliases,
            tags,
            status: "compiled".to_string(),
            error: None,
            chunks: chunks.len(),
        }
    }

    /// 전체 컴파일 파이프라인 — 원본 `compile`.
    pub fn compile(&self, raw_notes: &str) -> Vec<CompileResult> {
        let entities = self.extract_entities(raw_notes);
        entities
    }

    /// 컴파일 결과 저장 — 원본 `saveCompiled`.
    pub fn save_compiled(&self, results: &[CompileResult], output_dir: &std::path::Path) -> Result<usize, String> {
        std::fs::create_dir_all(output_dir)
            .map_err(|e| format!("Failed to create directory: {}", e))?;
        let mut count = 0;
        for result in results {
            if result.status == "compiled" {
                let path = output_dir.join(format!("{}.md", result.entity_id));
                let content = format!(
                    "---\ntitle: {}\naliases: [{}]\ntags: [{}]\n---\n\n{}",
                    result.title,
                    result.aliases.join(","),
                    result.tags.join(","),
                    result.body
                );
                std::fs::write(&path, &content)
                    .map_err(|e| format!("Failed to write '{}': {}", path.display(), e))?;
                count += 1;
            }
        }
        Ok(count)
    }
}

/// 원본 `compilePending` — 배치 컴파일 진입점. settings.secondBrain 게이트
/// (enabled AND compile.enabled) 로 pending raw 노트를 컴파일하고 마지막 시도 결과를
/// `.compile-diagnostic.json` 에 남긴다 (best-effort — 진단이 컴파일을 막지 않는다).
/// Rust 는 LLM 프로바이더 대신 규칙 기반 추출을 쓴다 (모듈 상단 주석).
pub fn compile_pending(
    brain: &serde_json::Value,
    notes: &[(String, String)], // (raw_id, raw_text)
    output_dir: &std::path::Path,
) -> serde_json::Value {
    let enabled = brain.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let compile_enabled = brain
        .get("compile")
        .and_then(|c| c.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true); // 원본 기본값 compile.enabled=true.
    if !enabled || !compile_enabled {
        let diag = write_compile_diagnostic(brain, CompileDiagnosticOutcome::Disabled, 0, 0, 0, 0);
        return diag;
    }
    if notes.is_empty() {
        return write_compile_diagnostic(brain, CompileDiagnosticOutcome::NoPending, 0, 0, 0, 0);
    }
    let compiler = OpenKbCompiler::new(None, None);
    let results: Vec<CompileResult> = notes
        .iter()
        .flat_map(|(raw_id, text)| {
            // B-5: 본문을 별칭+출처 페이지로 **대체**하면 사용자가 적은 내용이 컴파일 결과에서 사라졌다.
            // `compile_entity` 가 이미 (별칭+출처 페이지 + 원문)을 만든다 — 출처 id 만 넘겨 그대로 쓴다.
            compiler.extract_entities_from(text, Some(raw_id))
        })
        .collect();
    // Q-42: 쓰기 실패를 `unwrap_or(0)` 으로 삼키면 "completed, built 0" 만 남아 원인을 알 수 없다 — 사유를 결과에 싣는다.
    let (built, write_error) = match compiler.save_compiled(&results, output_dir) {
        Ok(n) => (n, None),
        Err(e) => (0, Some(e)),
    };
    let skipped = results.iter().filter(|r| r.status == "skipped").count();
    let mut diag = write_compile_diagnostic(
        brain,
        CompileDiagnosticOutcome::Completed,
        notes.len(),
        built,
        0,
        skipped,
    );
    if let Some(error) = write_error {
        diag["error"] = serde_json::json!(error);
    }
    diag
}

/// 진단 기록 — 원본 `writeCompileDiagnostic` + `readCompileDiagnostic`.
/// 경로: `secondBrain.path` (원본 `resolveBrainPath` — 미설정 시 `~/.connect-code/brain`), 파일명 `.compile-diagnostic.json`.
fn write_compile_diagnostic(
    brain: &serde_json::Value,
    outcome: CompileDiagnosticOutcome,
    pending_before: usize,
    built: usize,
    pending_after: usize,
    skipped: usize,
) -> serde_json::Value {
    let diag = serde_json::json!({
        "at": chrono_now(),
        "outcome": outcome.as_str(),
        "pendingBefore": pending_before,
        "built": built,
        "pendingAfter": pending_after,
        "skipped": skipped,
    });
    let dir = crate::brain::resolve_brain_path(brain);
    if let Ok(_) = std::fs::create_dir_all(&dir) {
        if let Ok(raw) = serde_json::to_string_pretty(&diag) {
            // best-effort — 실패해도 결과 자체는 돌려준다.
            let _ = std::fs::write(dir.join(".compile-diagnostic.json"), raw);
        }
    }
    diag
}

/// 마지막 컴파일 시도 결과 조회 — 원본 `readCompileDiagnostic`.
pub fn read_compile_diagnostic(brain: &serde_json::Value) -> Option<serde_json::Value> {
    let path = crate::brain::resolve_brain_path(brain).join(".compile-diagnostic.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
}

/// ISO-8601 시각 — 진단 `at` 필드 (원본 `new Date().toISOString()`).
fn chrono_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("unix:{}", d.as_secs()))
        .unwrap_or_else(|_| "unix:0".to_string())
}

/// 엔티티 본문 구성 — 원본 `buildEntityBody`.
/// 기존 본문의 별칭·출처 섹션에서 이전 항목을 읽고, 새 항목과 병합(중복 제거).
pub fn build_entity_body(
    existing_body: Option<&str>,
    concept_title: &str,
    raw_id: &str,
    new_aliases: &[String],
) -> (String, Vec<String>) {
    let prior_aliases = existing_body
        .map(|b| section_bullets(b, "별칭"))
        .unwrap_or_default();
    let prior_provenance = existing_body
        .map(|b| section_bullets(b, "출처"))
        .unwrap_or_default();

    let mut alias_values: Vec<String> = prior_aliases;
    alias_values.extend(new_aliases.iter().cloned());
    let aliases = unique_case_insensitive(&alias_values);

    let provenance_line = format!("{concept_title} (raw {raw_id})");
    let mut prov_values: Vec<String> = vec![provenance_line];
    prov_values.extend(prior_provenance);
    let provenance: Vec<String> = unique_case_insensitive(&prov_values);
    let provenance: Vec<String> = provenance.into_iter().take(20).collect();

    let mut lines: Vec<String> = vec![
        "> Entity referenced by compiled concept pages.".to_string(),
        String::new(),
    ];
    if !aliases.is_empty() {
        lines.push("## 별칭 (Aliases)".to_string());
        lines.push(String::new());
        for a in &aliases {
            lines.push(format!("- {a}"));
        }
        lines.push(String::new());
    }
    lines.push("## 출처 (Provenance)".to_string());
    lines.push(String::new());
    for p in &provenance {
        lines.push(format!("- {p}"));
    }
    (lines.join("\n").trim().to_string(), aliases)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_ci_keeps_first_order() {
        let v = vec![
            "Alpha".to_string(),
            "alpha".to_string(),
            "Beta".to_string(),
            "".to_string(),
            " beta ".to_string(),
        ];
        assert_eq!(unique_case_insensitive(&v), vec!["Alpha", "Beta"]);
    }

    #[test]
    fn section_bullets_reads_under_heading() {
        let md = "# title\n## 별칭 (Aliases)\n\n- a1\n- a2\n\n## 출처 (Provenance)\n- p1\n";
        let aliases = section_bullets(md, "별칭");
        assert_eq!(aliases, vec!["a1", "a2"]);
        let prov = section_bullets(md, "출처");
        assert_eq!(prov, vec!["p1"]);
        // 없는 heading — 빈.
        assert!(section_bullets(md, "없는").is_empty());
    }

    #[test]
    fn extract_bullet_section_short_only() {
        let md = "## 관련 개념\n- short one\n- this is a very long phrase here\n- ok\n";
        let items = extract_bullet_section(md, "관련 개념");
        assert_eq!(items, vec!["short one", "ok"]);
    }

    #[test]
    fn extract_bullet_section_strips_markdown() {
        // 원본 정규식 `[#*`\[\]]` — `#`·`*`·`` ` ``·`[`·`]` 만 제거(괄호 `()` 는 유지).
        let md = "## 항목\n- [linked](x) `code`\n";
        let items = extract_bullet_section(md, "항목");
        assert_eq!(items, vec!["linked(x) code"]);
    }

    /// B-5: 컴파일된 페이지는 사용자가 적은 본문을 보존하고, 출처에는 raw id 가 들어간다.
    #[test]
    fn compile_pending_keeps_the_note_body_and_raw_provenance() {
        let dir = std::env::temp_dir().join(format!("connect-kb-{}", uuid::Uuid::new_v4()));
        let brain = serde_json::json!({ "enabled": true, "path": dir.join("brain").to_string_lossy() });
        let out_dir = dir.join("concepts");
        let notes = vec![("raw-77".to_string(), "# Idea One

- 중요한 본문 문장
".to_string())];
        let r = compile_pending(&brain, &notes, &out_dir);
        let page = std::fs::read_to_string(out_dir.join("idea-one.md")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(page.contains("중요한 본문 문장"), "본문이 사라지면 안 된다: {page} / {r}");
        assert!(page.contains("(raw raw-77)"), "{page}");
    }

    /// Q-42: 컴파일 페이지를 쓰지 못하면 사유가 결과에 남는다 (예전엔 `unwrap_or(0)` 으로 삼켰다).
    #[test]
    fn compile_pending_reports_why_it_could_not_write() {
        let dir = std::env::temp_dir().join(format!("connect-kb-err-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let brain = serde_json::json!({ "enabled": true, "path": dir.join("brain").to_string_lossy() });
        // 출력 폴더 자리에 파일을 둬 폴더를 만들 수 없게 한다.
        let blocked = dir.join("concepts");
        std::fs::write(&blocked, "not a folder").unwrap();
        let notes = vec![("raw-1".to_string(), "# Idea\n\n- body\n".to_string())];
        let r = compile_pending(&brain, &notes, &blocked);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(r["built"], 0, "{r}");
        assert!(r["error"].as_str().is_some_and(|e| e.contains("Failed")), "{r}");
    }

    /// B-5: 기호뿐인 제목도 빈 파일 이름(`.md`)이 되지 않는다.
    #[test]
    fn symbol_only_title_gets_a_hash_slug() {
        let c = OpenKbCompiler::new(None, None);
        let r = c.extract_entities("# ???

- body
");
        assert_eq!(r.len(), 1);
        assert!(r[0].entity_id.starts_with("entity-"), "{}", r[0].entity_id);
    }

    #[test]
    fn build_entity_body_new() {
        let (body, aliases) = build_entity_body(None, "Concept A", "raw-1", &["alias1".to_string()]);
        assert!(body.contains("> Entity referenced by compiled concept pages."));
        assert!(body.contains("## 별칭 (Aliases)"));
        assert!(body.contains("- alias1"));
        assert!(body.contains("## 출처 (Provenance)"));
        assert!(body.contains("- Concept A (raw raw-1)"));
        assert_eq!(aliases, vec!["alias1"]);
    }

    #[test]
    fn build_entity_body_merges_prior() {
        let existing = "# t\n## 별칭 (Aliases)\n\n- old1\n\n## 출처 (Provenance)\n- old-src\n";
        let (body, aliases) = build_entity_body(
            Some(existing),
            "Concept B",
            "raw-2",
            &["old1".to_string(), "new2".to_string()],
        );
        // old1 중복 제거, new2 추가.
        assert_eq!(aliases, vec!["old1", "new2"]);
        // 출처 — 새 항목이 먼저, 이후 이전 항목.
        assert!(body.contains("- Concept B (raw raw-2)"));
        assert!(body.contains("- old-src"));
    }

    #[test]
    fn build_entity_body_no_aliases() {
        let (body, aliases) = build_entity_body(None, "C", "r", &[]);
        assert!(aliases.is_empty());
        // 별칭 섹션 없음.
        assert!(!body.contains("## 별칭"));
        // 출처만.
        assert!(body.contains("## 출처 (Provenance)"));
    }

    #[test]
    fn diagnostic_outcome_strings() {
        assert_eq!(CompileDiagnosticOutcome::Disabled.as_str(), "disabled");
        assert_eq!(CompileDiagnosticOutcome::Completed.as_str(), "completed");
        assert_eq!(
            CompileDiagnosticOutcome::ProviderUnavailable.as_str(),
            "provider-unavailable"
        );
    }

    #[test]
    fn compile_pipeline_single_entity() {
        let compiler = OpenKbCompiler::new(Some("openai"), Some("gpt-4"));
        let raw = "# Test Concept\n\nThis is a test concept.\n\n## 별칭\n- test alias\n\n## 태그\n- test tag\n";
        let results = compiler.compile(raw);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Test Concept");
        assert_eq!(results[0].entity_id, "test-concept");
        assert_eq!(results[0].aliases, vec!["test alias"]);
        assert_eq!(results[0].tags, vec!["test tag"]);
        assert_eq!(results[0].status, "compiled");
    }

    #[test]
    fn compile_pipeline_multiple_entities() {
        let compiler = OpenKbCompiler::new(Some("openai"), Some("gpt-4"));
        let raw = "# Concept A\n\nContent A.\n\n# Concept B\n\nContent B.\n";
        let results = compiler.compile(raw);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Concept A");
        assert_eq!(results[1].title, "Concept B");
    }

    #[test]
    fn compile_save_compiled() {
        let root = std::env::temp_dir().join(format!("connect-compile-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let compiler = OpenKbCompiler::new(Some("openai"), Some("gpt-4"));
        let raw = "# Test Entity\n\nTest content.\n";
        let results = compiler.compile(raw);
        let count = compiler.save_compiled(&results, &root).unwrap();
        assert_eq!(count, 1);
        let saved_file = root.join("test-entity.md");
        assert!(saved_file.exists());
        let content = std::fs::read_to_string(&saved_file).unwrap();
        assert!(content.contains("title: Test Entity"));
        assert!(content.contains("Test content."));
        let _ = std::fs::remove_dir_all(&root);
    }
}
