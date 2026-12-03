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
    workspace.join(".connect-code").join("brain")
}

/// 설정의 secondBrain 블록 — 원본처럼 설정에서 읽는다 (원본 훅도 ctx.settings 를 live 로 읽는다).
fn brain_settings(settings: Option<&crate::config::Settings>) -> serde_json::Value {
    settings
        .and_then(|s| s.raw.get("secondBrain").cloned())
        .unwrap_or(serde_json::Value::Null)
}

/// 볼트 경로 — 원본 `resolveBrainPath`: `secondBrain.path` 미설정 시 `~/.connect-code/brain`.
/// (Rust 정본 경로인 `.connect-code/brain/` 과 같은 자리 — path 가 있으면 그 경로 쓴다.)
pub fn resolve_brain_path(brain: &serde_json::Value) -> std::path::PathBuf {
    match brain.get("path").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => home_dir().join(".connect-code").join("brain"),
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
    notes: Vec<BrainNote>,
    workspace: std::path::PathBuf,
}

impl BrainVault {
    pub fn load(workspace: &Path) -> Self {
        let path = brain_dir(workspace).join("vault.json");
        let notes: Vec<BrainNote> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        BrainVault {
            notes,
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        BrainVault {
            notes: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 개념 저장 — `brain_write`.
    pub fn write(&mut self, title: &str, tags: &[String], body: &str) -> String {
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
        self.save();
        id
    }

    pub fn get(&self, id: &str) -> Option<&BrainNote> {
        self.notes.iter().find(|n| n.id == id)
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
        self.save();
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
            .notes
            .iter()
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
            .notes
            .iter()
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
        for n in &self.notes {
            store.add(&n.id, &n.body);
        }
        store.search(query, limit)
    }

    /// 공통 태그 그래프 — 원본 `BrainGraph.from_shared_tags`.
    pub fn graph(&self) -> crate::brain_vec::BrainGraph {
        let notes: Vec<(String, Vec<String>)> = self
            .notes
            .iter()
            .map(|n| (n.id.clone(), n.tags.clone()))
            .collect();
        crate::brain_vec::BrainGraph::from_shared_tags(&notes)
    }

    /// 최근 노트 — `brain_read`.
    pub fn recent(&self, limit: usize) -> Vec<&BrainNote> {
        let mut v: Vec<&BrainNote> = self.notes.iter().collect();
        v.truncate(limit.max(1));
        v
    }

    pub fn len(&self) -> usize {
        self.notes.len()
    }

    pub fn save(&self) {
        let dir = brain_dir(&self.workspace);
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            if let Ok(raw) = serde_json::to_string_pretty(&self.notes) {
                let _ = std::fs::write(dir.join("vault.json"), raw);
            }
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
    let mut vault = BrainVault::load(workspace);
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
            let id = vault.write(title, &tags, body);
            ensure_obsidian_config(workspace, settings);
            // 저장 → 컴파일 파이프라인 (원본 규약: 저장된 노트는 배치로 컴파일된다 —
            // 여기선 저장 시점에 그 배치 진입점을 탄다. 게이트 꺼져 있으면 아무것도 안 한다).
            let brain = brain_settings(settings);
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
                out.get("built")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
            } else {
                0
            };
            (
                true,
                json!({ "id": id, "compiledPages": compiled }),
                format!("concept saved: {id}"),
            )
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
                (
                    true,
                    json!({
                        "notes": vault.recent(10).iter().map(|n| json!({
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
        let brain_dir = dir.join(".connect-code").join("brain");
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

    #[test]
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
        assert!(!dir.join(".connect-code/brain/.obsidian/app.json").exists());

        let mut s_on = crate::config::Settings::default();
        s_on.raw["secondBrain"]["obsidian"]["writeObsidianConfig"] = json!(true);
        let (ok2, _, _) = run_tool(
            "brain_write",
            &json!({ "title": "OnNote", "body": "y" }),
            &dir,
            Some(&s_on),
        );
        assert!(ok2);
        assert!(dir.join(".connect-code/brain/.obsidian/app.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
