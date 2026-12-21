//! Second Brain — 원본 `src/engine/runtime` 의 `OkfVaultStore`/`VaultIndexRetriever`/`ProjectMemoryStore` 핵심.
//!
//! 작업공간의 개념 노트(vault)를 `.connect-code/brain/` 에 markdown 으로 저장하고,
//! 키워드 검색으로 과거 결정을 회상한다.
//! - `brain_write` — 개념 저장(제목 · 태그 · 본문).
//! - `brain_query` — 키워드 일치 점수 검색.
//! - `brain_read` — 최근 노트 목록(또는 id 로 본문).
//!
//! 원본의 임베딩/벡터 검색(`BrainEmbedder`/`BrainVectorStore`)은 재구현하지 않고
//! **키워드 점수** 로 대체한다(외부 의존성 없음).

use serde_json::{json, Value};
use std::path::Path;

use crate::context_index;

/// vault 디렉터리 — `.connect-code/brain/`.
fn brain_dir(workspace: &Path) -> std::path::PathBuf {
    crate::storage::root(&workspace).join("brain")
}

/// 설정의 secondBrain 블록 — 원본처럼 설정에서 읽는다 (원본 훅도 ctx.settings 를 live 로 읽는다).
fn brain_settings(settings: Option<&crate::config::Settings>) -> serde_json::Value {
    settings
        .and_then(|s| s.raw.get("secondBrain").cloned())
        .unwrap_or(serde_json::Value::Null)
}

/// `secondBrain.path` — 비었거나 없으면 `None`(Markdown 볼트는 작업폴더의 기본 위치를 쓴다).
fn settings_brain_path(settings: Option<&crate::config::Settings>) -> Option<&str> {
    settings
        .and_then(|s| s.raw_str("secondBrain.path"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// 볼트 경로 — 원본 `resolveBrainPath`: `secondBrain.path` 미설정 시 `<데이터 루트>/brain`
/// (예전 `~/.connect-code/brain` 만 있으면 그곳). path 가 있으면 그 경로 쓴다.
pub fn resolve_brain_path(brain: &serde_json::Value) -> std::path::PathBuf {
    match brain.get("path").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => {
            // plan/12: 기본은 사용자 데이터 폴더의 `brain/`. 예전 기본(`~/.connect-code/brain`)만 있으면 그것을 계속 읽는다.
            let current = crate::session::data_root().join("brain");
            let legacy = home_dir().join(".connect-code").join("brain");
            if !current.exists() && legacy.is_dir() {
                legacy
            } else {
                current
            }
        }
    }
}

fn home_dir() -> std::path::PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

/// 한 개념 노트 — 원본 `OkfVaultStore` 의 항목.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct BrainNote {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created: String,
}

/// vault 저장소 — 원본 `OkfVaultStore`.
pub struct BrainVault {
    /// `vault.json` 에 저장되는 개념 노트(저장 대상은 이것뿐이다).
    notes: Vec<BrainNote>,
    /// RD5-6: Markdown 볼트(`.md` 파일, 데스크톱 노트 브라우저가 만든 것)에서 읽은 노트.
    /// 검색 · 읽기 전용이며 `save()` 가 쓰지 않는다 — `load_with_markdown` 으로만 채워진다.
    external: Vec<BrainNote>,
    workspace: std::path::PathBuf,
}

/// RD5-6: Markdown 볼트 스캔 상한 — 데스크톱 노트 브라우저(`BRAIN_SCAN_MAX_*`)와 맞춘다.
const MD_SCAN_MAX_DEPTH: usize = 16;
const MD_SCAN_MAX_NOTES: usize = 500;
/// 노트 한 개에서 읽는 최대 바이트(넘으면 앞부분만 — 키워드 검색용으로 충분하다).
const MD_NOTE_MAX_BYTES: usize = 64 * 1024;

/// 스캔 결과 캐시 — 매 턴(`query_and_inject`) 볼트 전체를 다시 읽지 않도록, 파일 목록의
/// (경로 · 크기 · 수정 시각)이 그대로면 읽어 둔 노트를 재사용한다.
type MdSignature = Vec<(std::path::PathBuf, u64, Option<std::time::SystemTime>)>;
type MdCache = std::collections::HashMap<std::path::PathBuf, (MdSignature, Vec<BrainNote>)>;

fn md_cache() -> &'static std::sync::Mutex<MdCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<MdCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(MdCache::new()))
}

/// 폴더를 재귀로 훑어 `.md` 파일 목록을 모은다(점으로 시작하는 폴더 · 파일 제외).
fn collect_md_files(dir: &Path, depth: usize, out: &mut MdSignature) {
    if depth > MD_SCAN_MAX_DEPTH || out.len() >= MD_SCAN_MAX_NOTES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for entry in entries {
        if out.len() >= MD_SCAN_MAX_NOTES {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            collect_md_files(&entry.path(), depth + 1, out);
        } else if ft.is_file() && name.to_lowercase().ends_with(".md") {
            let meta = entry.metadata().ok();
            out.push((
                entry.path(),
                meta.as_ref().map(|m| m.len()).unwrap_or(0),
                meta.and_then(|m| m.modified().ok()),
            ));
        }
    }
}

/// YAML 머리말(`---` … `---`)을 떼고 `(tags, 본문)` 을 돌려준다. 머리말이 없으면 태그 없음.
/// 태그는 `tags: [a, b]` · `tags: a, b` · `tags:` 뒤 `- a` 목록 셋 다 읽는다.
fn split_markdown_frontmatter(content: &str) -> (Vec<String>, &str) {
    let text = content.trim_start_matches('\u{feff}');
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return (Vec::new(), text);
    };
    let mut offset = 0usize;
    let mut tags: Vec<String> = Vec::new();
    let mut in_tag_list = false;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim_end() == "---" {
            return (tags, &rest[offset + line.len()..]);
        }
        offset += line.len();
        let t = trimmed.trim();
        if let Some(value) = t.strip_prefix("tags:") {
            let value = value.trim().trim_matches(['[', ']']);
            in_tag_list = value.is_empty();
            tags.extend(
                value
                    .split(',')
                    .map(|s| s.trim().trim_matches(['"', '\'', '#']).to_string())
                    .filter(|s| !s.is_empty()),
            );
        } else if in_tag_list {
            if let Some(item) = t.strip_prefix("- ") {
                let item = item.trim().trim_matches(['"', '\'', '#']);
                if !item.is_empty() {
                    tags.push(item.to_string());
                }
            } else if !t.is_empty() {
                in_tag_list = false;
            }
        }
    }
    // 닫는 `---` 가 없으면 머리말이 아니라 본문의 가로줄이다.
    (Vec::new(), text)
}

fn read_markdown_notes(root: &Path) -> Vec<BrainNote> {
    use std::io::Read;
    let mut files: MdSignature = Vec::new();
    collect_md_files(root, 0, &mut files);
    if let Ok(cache) = md_cache().lock() {
        if let Some((sig, notes)) = cache.get(root) {
            if *sig == files {
                return notes.clone();
            }
        }
    }
    let mut notes = Vec::with_capacity(files.len());
    for (path, _, modified) in &files {
        let mut buf = Vec::new();
        let ok = std::fs::File::open(path)
            .and_then(|f| f.take(MD_NOTE_MAX_BYTES as u64).read_to_end(&mut buf))
            .is_ok();
        if !ok {
            continue;
        }
        let content = String::from_utf8_lossy(&buf);
        let (tags, body) = split_markdown_frontmatter(&content);
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = body
            .lines()
            .find_map(|l| l.trim().strip_prefix("# ").map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(stem);
        let created = modified
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        notes.push(BrainNote {
            id: format!("md:{rel}"),
            title,
            tags,
            body: body.to_string(),
            created,
        });
    }
    if let Ok(mut cache) = md_cache().lock() {
        cache.insert(root.to_path_buf(), (files, notes.clone()));
    }
    notes
}

impl BrainVault {
    pub fn load(workspace: &Path) -> Self {
        let path = brain_dir(workspace).join("vault.json");
        // plan/11 N-2: 읽을 수 없는 파일은 백업한 뒤 비운다 — 다음 저장이 원본을 덮어쓰지 못하게.
        let notes: Vec<BrainNote> = crate::storage::read_json_or_backup(&path);
        BrainVault {
            notes,
            external: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// RD5-6: `vault.json` 개념 노트에 더해 Markdown 볼트의 `.md` 노트도 검색 · 읽기 대상으로
    /// 싣는다(`brain_query` · `brain_read` · 컨텍스트 주입). 볼트 위치는 `secondBrain.path`,
    /// 비었으면 `<작업폴더>/.connect-code/brain` — 데스크톱 노트 브라우저와 같은 규칙이다.
    /// `.md` 노트는 읽기 전용이라 `save()` 에 섞이지 않는다.
    pub fn load_with_markdown(workspace: &Path, configured_path: Option<&str>) -> Self {
        let mut vault = Self::load(workspace);
        let root = match configured_path.map(str::trim) {
            Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
            _ => brain_dir(workspace),
        };
        if root.is_dir() {
            vault.external = read_markdown_notes(&root);
        }
        vault
    }

    /// 개념 노트 + Markdown 노트 전체.
    fn all_notes(&self) -> impl Iterator<Item = &BrainNote> {
        self.notes.iter().chain(self.external.iter())
    }

    pub fn new(workspace: &Path) -> Self {
        BrainVault {
            notes: Vec::new(),
            external: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 개념 저장 — `brain_write`. 저장 실패는 stderr 경고로만 알린다(`write_checked` 는 실패를 돌려준다).
    pub fn write(&mut self, title: &str, tags: &[String], body: &str) -> String {
        let id = self.push_note(title, tags, body);
        self.save_or_warn();
        id
    }

    /// plan/11 N-2: 저장이 실패하면 `Err(사유)` — 도구가 모델에 "저장됨" 이라고 거짓 보고하지 않게 한다.
    pub fn write_checked(&mut self, title: &str, tags: &[String], body: &str) -> Result<String, String> {
        let id = self.push_note(title, tags, body);
        self.save().map(|_| id)
    }

    fn push_note(&mut self, title: &str, tags: &[String], body: &str) -> String {
        let id = format!("br-{}", uuid::Uuid::new_v4().simple());
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        self.notes.push(BrainNote {
            id: id.clone(),
            title: title.to_string(),
            tags: tags.to_vec(),
            body: body.to_string(),
            created,
        });
        id
    }

    pub fn get(&self, id: &str) -> Option<&BrainNote> {
        self.all_notes().find(|n| n.id == id)
    }

    /// DL-11(코드감사 2026-12-01): 기존 vault 노트를 제자리에서 고친다 — `brain_save_note`
    /// 가 `vault:<id>` 경로를 이것 없이 그냥 `write`(새 노트)로 떨어뜨리면, 원본 노트는
    /// 그대로 남고 `vault-<id>.md`라는 전혀 다른(그리고 혼란스러운) 파일이 하나 더 생긴다.
    /// id 가 없으면 `false`(호출자가 안내 문구를 고른다).
    pub fn update(&mut self, id: &str, title: &str, tags: &[String], body: &str) -> bool {
        let Some(note) = self.notes.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        note.title = title.to_string();
        note.tags = tags.to_vec();
        note.body = body.to_string();
        self.save_or_warn();
        true
    }

    /// 키워드 검색 — 원본 `VaultIndexRetriever`.
    /// 점수: 제목 일치 3 · 태그 2 · 본문 1 (쿼리 토큰당).
    pub fn query(&self, text: &str, limit: usize) -> Vec<(usize, &BrainNote)> {
        let tokens: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let mut scored: Vec<(usize, &BrainNote)> = self
            .all_notes()
            .map(|n| {
                let mut score = 0;
                let title = n.title.to_lowercase();
                let tags = n.tags.iter().map(|t| t.to_lowercase()).collect::<Vec<_>>();
                let body = n.body.to_lowercase();
                for tok in &tokens {
                    if title.contains(tok.as_str()) {
                        score += 3;
                    }
                    if tags.iter().any(|t| t.contains(tok.as_str())) {
                        score += 2;
                    }
                    if body.contains(tok.as_str()) {
                        score += 1;
                    }
                }
                (score, n)
            })
            .filter(|(s, _)| *s > 0)
            .collect();
        // 같은 점수이면 **코사인 유사도**로 가른다 — 원본 `BrainVectorStore` 는
        // 키워드 색인 후보를 임베딩으로 다시 순위에 올린다(VaultIndexRetriever).
        let query_embedding = crate::brain_vec::BrainEmbedder::embed(text);
        let semantic: std::collections::HashMap<String, f64> = self
            .all_notes()
            .map(|n| (n.id.clone(), query_embedding.cosine_similarity(&crate::brain_vec::BrainEmbedder::embed(&n.body))))
            .collect();
        scored.sort_by(|a, b| {
            b.0
                .cmp(&a.0)
                .then(
                    semantic
                        .get(&b.1.id)
                        .unwrap_or(&0.0)
                        .partial_cmp(semantic.get(&a.1.id).unwrap_or(&0.0))
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
                .then_with(|| b.1.id.cmp(&a.1.id))
        });
        scored.truncate(limit.max(1));
        scored
    }

    /// 순수 시맨틱 검색 — 원본 `BrainVectorStore.search`. 키워드 일치 0인 노트도
    /// 내용이 비슷하면 올라온다(키워드 검색과 다른 점). `(id, 코사인 유사도)`.
    pub fn semantic_search(&self, query: &str, limit: usize) -> Vec<(String, f64)> {
        let mut store = crate::brain_vec::BrainVectorStore::new();
        for n in self.all_notes() {
            store.add(&n.id, &n.body);
        }
        store.search(query, limit)
    }

    /// 공통 태그 그래프 — 원본 `BrainGraph.from_shared_tags`.
    pub fn graph(&self) -> crate::brain_vec::BrainGraph {
        let notes: Vec<(String, Vec<String>)> = self
            .all_notes()
            .map(|n| (n.id.clone(), n.tags.clone()))
            .collect();
        crate::brain_vec::BrainGraph::from_shared_tags(&notes)
    }

    /// 최근 노트 — `brain_read`.
    pub fn recent(&self, limit: usize) -> Vec<&BrainNote> {
        // `notes` 는 뒤에 쌓이므로 거꾸로 읽어야 최신이 먼저다.
        // 외부 `.md` 노트는 파일 이름 순으로 들어 있다 — 수정 시각(`created`, 초) 내림차순으로 바꿔 "최근" 이 되게 한다(plan/43 R-25).
        let mut external: Vec<&BrainNote> = self.external.iter().collect();
        external.sort_by(|a, b| {
            let secs = |n: &BrainNote| n.created.parse::<u64>().unwrap_or(0);
            secs(b).cmp(&secs(a))
        });
        self.notes.iter().rev().chain(external).take(limit.max(1)).collect()
    }

    pub fn len(&self) -> usize {
        self.notes.len() + self.external.len()
    }

    pub fn save(&self) -> Result<(), String> {
        crate::storage::save_json_atomic(&brain_dir(&self.workspace).join("vault.json"), &self.notes)
    }

    fn save_or_warn(&self) {
        if let Err(e) = self.save() {
            crate::storage::warn_save_failed_once("brain vault", &e);
        }
    }
}

fn ensure_obsidian_config(workspace: &Path, settings: Option<&crate::config::Settings>) {
    let write_cfg = settings
        .map(|s| s.raw_bool("secondBrain.obsidian.writeObsidianConfig", true))
        .unwrap_or(true);
    if !write_cfg {
        return;
    }
    let obs_dir = brain_dir(workspace).join(".obsidian");
    let app_json = obs_dir.join("app.json");
    if !app_json.exists() && std::fs::create_dir_all(&obs_dir).is_ok() {
        let _ = std::fs::write(&app_json, "{}\n");
    }
}

/// 도구 실행 — `brain_write` · `brain_query` · `brain_read`.
/// `settings` 는 컴파일 게이트 (`secondBrain`) 를 live 로 읽는 데 쓴다 (원본 규약).
pub fn run_tool(
    name: &str,
    input: &Value,
    workspace: &Path,
    settings: Option<&crate::config::Settings>,
) -> (bool, Value, String) {
    // RD5-6: Markdown 볼트의 `.md` 노트도 검색 · 읽기 대상이다(쓰기는 `vault.json` 만).
    let mut vault = BrainVault::load_with_markdown(workspace, settings_brain_path(settings));
    match name {
        "brain_write" => {
            let title = input["title"].as_str().unwrap_or("");
            if title.trim().is_empty() {
                return (false, json!({}), "brain_write requires title".into());
            }
            let tags: Vec<String> = input["tags"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
                .unwrap_or_else(Vec::new);
            let body = input["body"]
                .as_str()
                .or_else(|| input["content"].as_str())
                .or_else(|| input["text"].as_str())
                .unwrap_or("");
            let id = match vault.write_checked(title, &tags, body) {
                Ok(id) => id,
                Err(e) => return (false, json!({}), format!("brain_write failed: concept was not saved ({e})")),
            };
            ensure_obsidian_config(workspace, settings);
            // 저장 → 컴파일 파이프라인 (원본 규약: 저장된 노트는 배치로 컴파일된다 —
            // 여기선 저장 시점에 그 배치 진입점을 탄다. 게이트 꺼져 있으면 아무것도 안 한다).
            let brain = brain_settings(settings);
            let mut compile_error: Option<String> = None;
            let compiled = if brain
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let out = crate::p14_kb::compile_pending(
                    &brain,
                    &[(id.clone(), format!("# {title}\n\n{body}"))],
                    &brain_dir(workspace).join("concepts"),
                );
                compile_error = out.get("error").and_then(|v| v.as_str()).map(str::to_string);
                out.get("built")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
            } else {
                0
            };
            let mut result = json!({ "id": id, "compiledPages": compiled });
            // Q-42: 노트는 저장됐지만 컴파일 페이지를 쓰지 못했다면 숨기지 않는다.
            if let Some(error) = compile_error {
                result["compileError"] = json!(error);
            }
            (true, result, format!("concept saved: {id}"))
        }
        "brain_query" => {
            let text = input["query"].as_str().unwrap_or("");
            let limit = input["limit"].as_u64().unwrap_or(5).max(1) as usize;
            let brain = brain_settings(settings);
            let mode = input["retrieval_mode"]
                .as_str()
                .or_else(|| input["retrievalMode"].as_str())
                .or_else(|| brain.get("retrievalMode").and_then(|v| v.as_str()))
                .or_else(|| brain.pointer("/retrieval/mode").and_then(|v| v.as_str()))
                .unwrap_or("hybrid");
            let graph = vault.graph();
            let hits_json: Vec<Value> = match mode {
                "vector" => {
                    // 순수 벡터 코사인 유사도 검색(BrainVectorStore).
                    vault
                        .semantic_search(text, limit)
                        .into_iter()
                        .filter_map(|(id, sim)| {
                            let n = vault.get(&id)?;
                            Some(json!({
                                "id": n.id,
                                "title": n.title,
                                "score": (sim * 100.0).round() / 100.0,
                                "semanticScore": (sim * 1000.0).round() / 1000.0,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                                "links": graph.neighbors(&n.id),
                            }))
                        })
                        .collect()
                }
                "vectorless" => {
                    // 키워드 점수 단독.
                    vault
                        .query(text, limit)
                        .into_iter()
                        .map(|(s, n)| {
                            json!({
                                "id": n.id,
                                "title": n.title,
                                "score": s,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                                "links": graph.neighbors(&n.id),
                            })
                        })
                        .collect()
                }
                _ => {
                    // 하이브리드(키워드 + BrainVectorStore 코사인 유사도 + 그래프 이웃 결합).
                    let kw_hits = vault.query(text, limit * 2);
                    let vec_hits = vault.semantic_search(text, limit * 2);
                    let mut combined: std::collections::HashMap<String, (f64, usize, f64)> =
                        std::collections::HashMap::new();
                    for (rank, (s, n)) in kw_hits.iter().enumerate() {
                        let rrf = 1.0 / (60.0 + rank as f64 + 1.0);
                        let e = combined.entry(n.id.clone()).or_insert((0.0, 0, 0.0));
                        e.0 += rrf;
                        e.1 = *s;
                    }
                    for (rank, (id, sim)) in vec_hits.iter().enumerate() {
                        let rrf = 1.0 / (60.0 + rank as f64 + 1.0);
                        let e = combined.entry(id.clone()).or_insert((0.0, 0, 0.0));
                        e.0 += rrf;
                        e.2 = *sim;
                    }
                    let mut ranked: Vec<(String, f64, usize, f64)> = combined
                        .into_iter()
                        .map(|(id, (rrf, kw, sim))| (id, rrf, kw, sim))
                        .collect();
                    ranked.sort_by(|a, b| {
                        b.1.partial_cmp(&a.1)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| b.2.cmp(&a.2))
                            .then_with(|| b.0.cmp(&a.0))
                    });
                    ranked.truncate(limit);
                    ranked
                        .into_iter()
                        .filter_map(|(id, rrf, kw, sim)| {
                            let n = vault.get(&id)?;
                            Some(json!({
                                "id": n.id,
                                "title": n.title,
                                "score": if kw > 0 { json!(kw) } else { json!((rrf * 1000.0).round() / 1000.0) },
                                "hybridScore": (rrf * 1000.0).round() / 1000.0,
                                "semanticScore": (sim * 1000.0).round() / 1000.0,
                                "tags": n.tags,
                                "excerpt": n.body.chars().take(200).collect::<String>(),
                                "links": graph.neighbors(&n.id),
                            }))
                        })
                        .collect()
                }
            };
            let hit_count = hits_json.len();
            (
                true,
                json!({
                    "retrievalMode": mode,
                    "hits": hits_json,
                    "graphNodes": graph.node_count(),
                }),
                format!("{} hit(s)", hit_count),
            )
        }
        "brain_read" => {
            let id = input["id"].as_str().unwrap_or("");
            if !id.is_empty() {
                match vault.get(id) {
                    Some(n) => (true, json!({ "note": n }), "note read".into()),
                    None => (false, json!({}), format!("unknown note: {id}")),
                }
            } else {
                let limit = input["limit"].as_u64().unwrap_or(10) as usize;
                (
                    true,
                    json!({
                        "notes": vault.recent(limit).iter().map(|n| json!({
                            "id": n.id, "title": n.title, "tags": n.tags, "created": n.created,
                        })).collect::<Vec<_>>()
                    }),
                    format!("{} note(s)", vault.len()),
                )
            }
        }
        _ => (false, json!({}), format!("unknown brain tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_lists_external_markdown_notes_newest_first_not_alphabetically() {
        // plan/43 R-25: 파일 이름 순으로 들어 있던 외부 노트가 "최근" 으로 나오던 것.
        let mut vault = BrainVault::new(Path::new("."));
        let note = |id: &str, secs: &str| BrainNote { id: id.into(), title: id.into(), tags: Vec::new(), body: String::new(), created: secs.into() };
        vault.external = vec![note("md:a.md", "100"), note("md:b.md", "300"), note("md:c.md", "200")];
        let ids: Vec<&str> = vault.recent(3).iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["md:b.md", "md:c.md", "md:a.md"]);
    }

    /// plan/11 N-2: 저장이 실패하면 도구가 "저장됨" 이라고 하지 않는다.
    #[test]
    fn brain_write_reports_failure_instead_of_claiming_saved() {
        let dir = std::env::temp_dir().join(format!("connect-brain-fail-{}", uuid::Uuid::new_v4()));
        // vault.json 자리에 폴더를 둬 쓰기를 실패시킨다.
        std::fs::create_dir_all(crate::storage::root(&dir).join("brain").join("vault.json")).unwrap();
        let (ok, _, text) = run_tool("brain_write", &json!({ "title": "T", "body": "B" }), &dir, None);
        assert!(!ok, "{text}");
        assert!(text.contains("not saved"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/11 N-2: 손상된 vault.json 은 백업되고, 다음 저장이 원본을 지우지 않는다.
    #[test]
    fn corrupt_vault_is_kept_as_backup_before_the_next_save() {
        let dir = std::env::temp_dir().join(format!("connect-brain-bak-{}", uuid::Uuid::new_v4()));
        let bdir = crate::storage::root(&dir).join("brain");
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join("vault.json"), "[{\"id\": \"half").unwrap();
        let mut v = BrainVault::load(&dir);
        assert_eq!(v.len(), 0);
        v.write("New", &[], "body");
        let baks: Vec<_> = std::fs::read_dir(&bdir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("vault.json.corrupt-"))
            .collect();
        assert_eq!(baks.len(), 1);
        assert_eq!(std::fs::read_to_string(baks[0].path()).unwrap(), "[{\"id\": \"half");
        assert_eq!(BrainVault::load(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_read() {
        let dir = std::env::temp_dir().join(format!("connect-brain-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        let id = v.write("Rust engine", &["rust".into(), "engine".into()], "We use tokio for async.");
        assert!(v.get(&id).is_some());
        assert_eq!(v.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-06 (p7) — 저장 경로에서 컴파일 파이프라인이 실제로 돌아간다:
    /// secondBrain.enabled 켜진 설정 → brain_write → 개념 페이지 생성 + 진단 기록.
    #[test]
    fn brain_write_runs_compile_pipeline_when_enabled() {
        let dir = std::env::temp_dir().join(format!("connect-brain5-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let brain_dir = crate::storage::root(&dir).join("brain");
        std::fs::create_dir_all(&brain_dir).unwrap();
        std::fs::write(
            dir.join("connect-settings.json"),
            serde_json::to_string(&json!({ "secondBrain": { "enabled": true, "path": brain_dir.to_string_lossy() } })).unwrap(),
        )
        .unwrap();
        let settings = crate::config::Settings {
            raw: json!({ "secondBrain": { "enabled": true, "path": brain_dir.to_string_lossy() } }),
            ..Default::default()
        };
        let (ok, r, _) = run_tool(
            "brain_write",
            &json!({ "title": "Pipeline Concept", "tags": ["g06"], "body": "## 별칭 (Aliases)\n\n- gali\n\n본문 내용" }),
            &dir,
            Some(&settings),
        );
        assert!(ok);
        assert_eq!(r["compiledPages"], json!(1), "저장 시점에 개념 페이지가 컴파일돼야 한다");
        let page = brain_dir.join("concepts").join("pipeline-concept.md");
        assert!(page.exists(), "컴파일된 페이지가 저장 경로에 있어야 한다");
        let body = std::fs::read_to_string(&page).unwrap();
        assert!(body.contains("- gali"), "별칭 추출이 본문에 반영돼야 한다: {body}");
        assert!(body.contains("(raw "), "출처 라인 포함");
        // 진단 — 원본 readCompileDiagnostic 경로 규칙.
        // 원본 readCompileDiagnostic(brain) — 인자는 secondBrain 블록 (path 게이트).
        let diag = crate::p14_kb::read_compile_diagnostic(
            settings.raw.get("secondBrain").unwrap(),
        )
        .expect("마지막 시도 진단이 기록돼야 한다");
        assert_eq!(diag["outcome"], "completed");
        assert_eq!(diag["built"], json!(1));
        // 게이트 — enabled=false 면 아무것도 컴파일하지 않는다 (원본 기본값).
        let (ok2, r2, _) = run_tool("brain_write", &json!({ "title": "off", "body": "x" }), &dir, None);
        assert!(ok2);
        assert_eq!(r2["compiledPages"], json!(0), "설정 없으면 컴파일 안 함");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — 시맨틱 검색(brain_vec) 과 그래프가 실행 경로에서 동작한다.
    #[test]
    fn semantic_search_and_graph_are_wired() {
        let dir = std::env::temp_dir().join(format!("connect-brainv-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        let a = v.write("deploy", &["ops".into()], "rotate certificates");
        v.write("unrelated", &["ops".into()], "rotate the certificates quietly");
        v.write("nothing", &[], "completely different words here");
        let hits = v.semantic_search("rotate certificates", 3);
        assert_eq!(hits.len(), 2, "cosine search ranks the similar bodies");
        assert_eq!(hits[0].0, a, "the closer body ranks first");
        assert!(hits[0].1 > hits[1].1);
        // 공통 태그 그래프 — 두 노트가 연결된다.
        let g = v.graph();
        assert_eq!(g.node_count(), 2);
        assert_eq!(g.neighbors(&a).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_scores_title_higher() {
        let dir = std::env::temp_dir().join(format!("connect-brain2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut v = BrainVault::new(&dir);
        v.write("Rust engine design", &[], "uses tokio");
        v.write("Cooking notes", &[], "rusty spoon");
        let hits = v.query("rust engine", 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].1.title, "Rust engine design");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brain_read_lists_newest_first_up_to_limit() {
        let dir = std::env::temp_dir().join(format!("connect-brain-recent-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        for title in ["old", "new"] {
            assert!(run_tool("brain_write", &json!({ "title": title, "body": "b" }), &dir, None).0);
        }
        let (ok, r, _) = run_tool("brain_read", &json!({ "limit": 1 }), &dir, None);
        assert!(ok);
        assert_eq!(r["notes"].as_array().unwrap().len(), 1);
        assert_eq!(r["notes"][0]["title"], "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_tool_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-brain3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (ok, r, _) = run_tool(
            "brain_write",
            &json!({ "title": "decision", "tags": ["plan"], "body": "use graph" }),
            &dir,
            None,
        );
        assert!(ok);
        let (ok2, r2, _) = run_tool("brain_query", &json!({ "query": "plan graph" }), &dir, None);
        assert!(ok2);
        assert!(r2["hits"].as_array().unwrap().len() >= 1);
        let (ok3, r3, _) = run_tool("brain_read", &json!({}), &dir, None);
        assert!(ok3);
        assert!(r3["notes"].as_array().unwrap().len() >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_across_loads() {
        let dir = std::env::temp_dir().join(format!("connect-brain4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        {
            let mut v = BrainVault::new(&dir);
            v.write("persist", &[], "x");
        }
        let v2 = BrainVault::load(&dir);
        assert_eq!(v2.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RD5-6 — 데스크톱 노트 브라우저가 만든 `.md` 노트(`vault.json` 에 없음)도 `brain_query` ·
    /// `brain_read` 에 나오고, 쓰기는 `vault.json` 에 `.md` 노트를 섞지 않는다.
    #[test]
    fn rd5_6_markdown_vault_notes_are_found_by_brain_query() {
        let dir = std::env::temp_dir().join(format!("connect-brain-md-{}", uuid::Uuid::new_v4()));
        let vault_dir = crate::storage::root(&dir).join("brain");
        std::fs::create_dir_all(vault_dir.join("deep").join("er")).unwrap();
        std::fs::write(
            vault_dir.join("deep").join("er").join("invoice.md"),
            "---\ntitle: ignored\ntags: [billing, \"#ops\"]\n---\n# Quarterly Invoice Rules\n\nzebracorn approvals need two signers.\n",
        )
        .unwrap();
        std::fs::write(vault_dir.join(".hidden.md"), "zebracorn hidden").unwrap();

        // 기본 위치(설정 없음) — `vault.json` 은 없고 `.md` 노트만 있어도 찾는다.
        let (ok, r, _) = run_tool("brain_query", &json!({ "query": "zebracorn" }), &dir, None);
        assert!(ok);
        let hits = r["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "점으로 시작하는 파일은 건너뛴다: {hits:?}");
        assert_eq!(hits[0]["title"], "Quarterly Invoice Rules");
        assert_eq!(hits[0]["tags"], json!(["billing", "ops"]), "머리말 태그를 읽는다");
        assert!(
            !hits[0]["excerpt"].as_str().unwrap().contains("title: ignored"),
            "머리말은 본문에서 뺀다"
        );
        let id = hits[0]["id"].as_str().unwrap().to_string();
        assert_eq!(id, "md:deep/er/invoice.md");

        // brain_read(id) 로 본문을 읽는다.
        let (ok, r, _) = run_tool("brain_read", &json!({ "id": id }), &dir, None);
        assert!(ok, "{r}");
        assert!(r["note"]["body"].as_str().unwrap().contains("two signers"));

        // 쓰기는 vault.json 만 — `.md` 노트가 섞여 저장되지 않는다.
        let (ok, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "concept", "body": "saved by the model" }),
            &dir,
            None,
        );
        assert!(ok);
        let stored = std::fs::read_to_string(vault_dir.join("vault.json")).unwrap();
        assert!(stored.contains("saved by the model"));
        assert!(!stored.contains("zebracorn"), "읽기 전용 노트는 vault.json 에 복사되지 않는다");
        // `load`(데스크톱 목록이 쓰는 형태)는 `.md` 노트를 싣지 않는다 — 중복 표시 방지.
        assert_eq!(BrainVault::load(&dir).len(), 1);

        // 노트를 고치면(크기 · 수정 시각 변경) 캐시가 갱신된다.
        std::fs::write(
            vault_dir.join("deep").join("er").join("invoice.md"),
            "# Quarterly Invoice Rules\n\nnarwhalbeam replaces the old wording entirely.\n",
        )
        .unwrap();
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "narwhalbeam" }), &dir, None);
        assert_eq!(r["hits"].as_array().unwrap().len(), 1);
        let (_, r, _) = run_tool("brain_query", &json!({ "query": "zebracorn" }), &dir, None);
        assert!(r["hits"].as_array().unwrap().is_empty());

        // `secondBrain.path` 가 가리키는 다른 볼트도 같은 규칙으로 읽는다.
        let other = dir.join("my-obsidian");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("note.md"), "# Elsewhere\n\nquokkaloop lives here\n").unwrap();
        let settings = crate::config::Settings {
            raw: json!({ "secondBrain": { "path": other.to_string_lossy() } }),
            ..Default::default()
        };
        let (_, r, _) =
            run_tool("brain_query", &json!({ "query": "quokkaloop" }), &dir, Some(&settings));
        assert_eq!(r["hits"][0]["title"], "Elsewhere");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rd5_6_frontmatter_splitter_handles_list_tags_and_unclosed_blocks() {
        let (tags, body) = split_markdown_frontmatter("---\r\ntags:\r\n  - a\r\n  - \"b\"\r\nother: x\r\n---\r\nbody\r\n");
        assert_eq!(tags, vec!["a", "b"]);
        assert_eq!(body, "body\r\n");
        // 닫는 `---` 가 없으면 머리말이 아니다 — 본문 전체를 그대로 돌려준다.
        let (tags, body) = split_markdown_frontmatter("---\ntags: [x]\nno closing fence\n");
        assert!(tags.is_empty());
        assert!(body.starts_with("---"));
        let (tags, body) = split_markdown_frontmatter("\u{feff}plain");
        assert!(tags.is_empty());
        assert_eq!(body, "plain");
    }

    #[test]
    fn brain_query_supports_hybrid_vector_and_vectorless_modes() {
        let dir = std::env::temp_dir().join(format!("connect-brain-modes-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        run_tool(
            "brain_write",
            &json!({ "title": "DPAPI Vault", "tags": ["security", "windows"], "body": "Windows DPAPI encrypts local apiKey secrets safely." }),
            &dir,
            None,
        );
        run_tool(
            "brain_write",
            &json!({ "title": "WebView Theme", "tags": ["ui", "windows"], "body": "Dark and light themes synchronize contrast colors." }),
            &dir,
            None,
        );

        let (ok_h, res_h, _) = run_tool(
            "brain_query",
            &json!({ "query": "DPAPI encrypts secrets", "retrievalMode": "hybrid" }),
            &dir,
            None,
        );
        assert!(ok_h);
        assert_eq!(res_h["retrievalMode"], "hybrid");
        assert_eq!(res_h["hits"][0]["title"], "DPAPI Vault");
        assert!(res_h["hits"][0]["hybridScore"].as_f64().unwrap_or(0.0) > 0.0);

        let (ok_v, res_v, _) = run_tool(
            "brain_query",
            &json!({ "query": "contrast themes dark light", "retrievalMode": "vector" }),
            &dir,
            None,
        );
        assert!(ok_v);
        assert_eq!(res_v["retrievalMode"], "vector");
        assert_eq!(res_v["hits"][0]["title"], "WebView Theme");

        let (ok_k, res_k, _) = run_tool(
            "brain_query",
            &json!({ "query": "DPAPI", "retrievalMode": "vectorless" }),
            &dir,
            None,
        );
        assert!(ok_k);
        assert_eq!(res_k["retrievalMode"], "vectorless");
        assert_eq!(res_k["hits"][0]["title"], "DPAPI Vault");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_obsidian_config_setting_controls_dot_obsidian_creation() {
        let dir = std::env::temp_dir().join(format!("connect-brain-obs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s_off = crate::config::Settings::default();
        s_off.raw["secondBrain"]["obsidian"]["writeObsidianConfig"] = json!(false);
        let (ok1, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "OffNote", "body": "x" }),
            &dir,
            Some(&s_off),
        );
        assert!(ok1);
        assert!(!crate::storage::root(&dir).join("brain/.obsidian/app.json").exists());

        let mut s_on = crate::config::Settings::default();
        s_on.raw["secondBrain"]["obsidian"]["writeObsidianConfig"] = json!(true);
        let (ok2, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "OnNote", "body": "y" }),
            &dir,
            Some(&s_on),
        );
        assert!(ok2);
        assert!(crate::storage::root(&dir).join("brain/.obsidian/app.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
