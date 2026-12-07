//! 스킬 — 원본 `src/engine/tools/impls/skillTools` 의 `skill_lookup` 핵심.
//!
//! 워크스페이스의 `SKILL.md` 파일(프론트마터 `name`/`description` + 본문)을
//! 스캔해 이름·트리거·본문으로 검색한다. `skill_mcp_*`(MCP 서버 시작/중지)는
//! 외부 프로세스 관리가 필요해 재구현하지 않는다.

use serde_json::{json, Value};
use std::path::Path;

/// 한 스킬 — `SKILL.md` 한 파일.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Skill {
    /// 파일 경로(상대).
    pub path: String,
    /// 프론트마터 `name`(없으면 파일 이름).
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 본문(프론트마터 제외).
    #[serde(default)]
    pub body: String,
}

/// 스킬 저장소 — 워크스페이스 `SKILL.md` 스캔.
#[derive(Debug, Clone, Default)]
pub struct SkillStore {
    skills: Vec<Skill>,
}

impl SkillStore {
    pub fn new() -> Self {
        SkillStore {
            skills: Vec::new(),
        }
    }

    /// `workspace` 를 재귀 스캔해 `SKILL.md` 를 로드한다.
    /// `node_modules`/`.git`/`target` 은 건너뛴다.
    pub fn load(workspace: &Path) -> Self {
        let mut store = SkillStore::new();
        let mut stack = vec![workspace.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    let skip = matches!(
                        p.file_name().and_then(|n| n.to_str()),
                        Some("node_modules" | ".git" | "target" | ".tools")
                    );
                    if !skip {
                        stack.push(p);
                    }
                } else if p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == "SKILL.md")
                {
                    if let Ok(raw) = std::fs::read_to_string(&p) {
                        let (meta, body) = split_frontmatter(&raw);
                        let name = meta
                            .get("name")
                            .cloned()
                            .unwrap_or_else(|| {
                                p.parent()
                                    .and_then(|d| d.file_name())
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("skill")
                                    .to_string()
                            });
                        let rel = workspace
                            .strip_prefix(workspace)
                            .ok()
                            .and_then(|_| p.strip_prefix(workspace).ok())
                            .map(|r| r.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.to_string_lossy().to_string());
                        store.skills.push(Skill {
                            path: rel,
                            name,
                            description: meta.get("description").cloned().unwrap_or_default(),
                            body,
                        });
                    }
                }
            }
        }
        store
    }

    /// 이름·설명·본문 부분 일치 검색(대소문자 무시).
    pub fn search(&self, query: &str, limit: usize) -> Vec<&Skill> {
        let q = query.to_lowercase();
        self.skills
            .iter()
            .filter(|s| {
                s.name.to_lowercase().contains(&q)
                    || s.description.to_lowercase().contains(&q)
                    || s.body.to_lowercase().contains(&q)
            })
            .take(limit)
            .collect()
    }

    /// 전체 목록.
    pub fn list(&self) -> &[Skill] {
        &self.skills
    }
}

// ---------------------------------------------------------------- gstack 로더

/// `Skill/Gstack/<이름>/SKILL.md` 한 항목 — 원본 `GstackLoader.ts` 의 `GstackSkill`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GstackSkill {
    pub name: String,
    pub title: String,
    pub path: String,
    pub body: String,
}

/// 동봉 gstack 워크플로 스킬 로더 — 원본 `GstackLoader`.
/// 워크스페이스의 `Skill/Gstack/<이름>/SKILL.md` 를 읽는다 (원본과 같은 위치·같은 규칙).
pub struct GstackLoader {
    root: std::path::PathBuf,
}

impl GstackLoader {
    pub fn new(root: &Path) -> Self {
        GstackLoader {
            root: root.to_path_buf(),
        }
    }

    /// `Skill/Gstack` 의 스킬 목록 — 이름 오름차순. 디렉터리가 없으면 빈 목록.
    pub fn list(&self) -> Vec<GstackSkill> {
        let base = self.root.join("Skill").join("Gstack");
        let Ok(entries) = std::fs::read_dir(&base) else {
            return Vec::new();
        };
        let mut skills: Vec<GstackSkill> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let file = e.path().join("SKILL.md");
                let body = std::fs::read_to_string(&file).ok()?;
                let dir_name = e.file_name().to_string_lossy().into_owned();
                Some(GstackSkill {
                    name: slash_name(&dir_name),
                    title: title_from(&body, &dir_name),
                    path: file.to_string_lossy().into_owned(),
                    body,
                })
            })
            .collect();
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// 이름으로 하나 조회 — 원본 `GstackLoader.get`.
    ///
    /// plan/04 §3.3(2026-12-05): 호출부가 이미 정확한 디렉터리 이름을 아는 흔한 경우(대부분)
    /// 에는 `list()`로 `Skill/Gstack` 전체를 훑어 모든 `SKILL.md`를 읽지 않고, 그 이름의
    /// 파일 하나만 직접 읽는다. 디렉터리 이름이 `slash_name` 정규화 후에만 일치하는 경우
    /// (대소문자·슬러그 표기 차이)에만 기존 전체 스캔으로 폴백한다.
    pub fn get(&self, name: &str) -> Option<GstackSkill> {
        // SEC-H09: 경로 구분자·`..`·드라이브 문자를 거부해 `Skill/Gstack` 밖 경로 탐색을 차단한다.
        let safe_name = !name.is_empty()
            && !name.contains(['/', '\\', ':'])
            && name != "."
            && name != ".."
            && !name.contains("..");
        if safe_name {
            let base = self.root.join("Skill").join("Gstack");
            let direct = base.join(name).join("SKILL.md");
            if crate::workspace_guard::is_within_workspace(&base, &direct) {
                if let Ok(body) = std::fs::read_to_string(&direct) {
                    return Some(GstackSkill {
                        name: slash_name(name),
                        title: title_from(&body, name),
                        path: direct.to_string_lossy().into_owned(),
                        body,
                    });
                }
            }
        }
        let normalized = slash_name(name);
        self.list().into_iter().find(|s| s.name == normalized)
    }
}

/// 슬래시 이름 정규화 — 원본 `slashName`.
fn slash_name(value: &str) -> String {
    let lowered = value.to_lowercase();
    let stripped = match lowered.strip_prefix("gstack") {
        Some(rest) => rest.strip_prefix(['-', '_']).unwrap_or(rest),
        None => value,
    };
    let folded: String = folded_group(&stripped);
    folded.trim_matches('-').to_string()
}

/// 알파숫자 아닌 것을 `-` 로 접기 — 원본의 `replace(/[^a-zA-Z0-9]+/g, "-")`.
fn folded_group(value: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in value.chars() {
        if c.is_ascii_alphanumeric() {
            out.extend(c.to_lowercase());
            dash = false;
        } else if dash {
            // 이미 접혔다 — 연타는 한 번만.
        } else {
            out.push('-');
            dash = true;
        }
    }
    out
}

/// 첫 `# ` 제목 — 원본 `titleFrom`.
fn title_from(body: &str, fallback: &str) -> String {
    body.lines()
        .find(|line| line.starts_with("# "))
        .map(|line| line[2..].trim().to_string())
        .unwrap_or_else(|| fallback.to_string())
}

/// `skill` 도구 — 원본 `RegistryTools.ts` 의 `skill` (list / read).
pub fn skill_tool(loader: &GstackLoader, input: &Value) -> (bool, Value, String) {
    let action = input["action"].as_str().filter(|s| !s.is_empty()).unwrap_or("list");
    match action {
        "list" => (
            true,
            Value::Array(
                loader
                    .list()
                    .into_iter()
                    .map(|s| json!({ "name": s.name, "title": s.title, "path": s.path }))
                    .collect(),
            ),
            "skill list".into(),
        ),
        "read" => {
            let Some(name) = input["name"].as_str().filter(|s| !s.is_empty()) else {
                return (false, json!({}), "name is required for skill read".into());
            };
            match loader.get(name) {
                Some(s) => (
                    true,
                    json!({ "name": s.name, "title": s.title, "path": s.path, "body": s.body }),
                    format!("skill read: {name}"),
                ),
                None => (false, json!({}), format!("Skill not found: {name}")),
            }
        }
        other => (
            false,
            json!({}),
            format!("Unknown skill action: {other}. Use list or read."),
        ),
    }
}

/// `---` 프론트마터(key: value + YAML multiline `|`/`>`/들여쓰기 연속줄 지원, `BUG-041`) 분리.
fn split_frontmatter(raw: &str) -> (std::collections::BTreeMap<String, String>, String) {
    let mut meta = std::collections::BTreeMap::new();
    let stripped = raw.trim_start_matches('\u{feff}');
    if let Some(rest) = stripped.strip_prefix("---") {
        let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')).unwrap_or(rest);
        let lines: Vec<&str> = rest.lines().collect();
        if let Some(end_idx) = lines.iter().position(|l| l.trim() == "---") {
            let mut i = 0;
            while i < end_idx {
                let line = lines[i];
                if !line.starts_with(' ') && !line.starts_with('\t') {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_string();
                        let val_trim = v.trim();
                        if matches!(val_trim, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
                            let folded = val_trim.starts_with('>');
                            let mut parts = Vec::new();
                            let mut j = i + 1;
                            while j < end_idx && (lines[j].starts_with(' ') || lines[j].starts_with('\t') || lines[j].trim().is_empty()) {
                                parts.push(lines[j].trim());
                                j += 1;
                            }
                            let joined = if folded { parts.join(" ") } else { parts.join("\n") };
                            meta.insert(key, joined.trim().to_string());
                            i = j;
                            continue;
                        } else if val_trim.is_empty() {
                            let mut parts = Vec::new();
                            let mut j = i + 1;
                            while j < end_idx && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                parts.push(lines[j].trim());
                                j += 1;
                            }
                            meta.insert(key, parts.join(" "));
                            i = j;
                            continue;
                        } else {
                            let unquoted = val_trim
                                .strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                                .or_else(|| val_trim.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                                .unwrap_or(val_trim);
                            let mut combined = vec![unquoted.to_string()];
                            let mut j = i + 1;
                            while j < end_idx && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                combined.push(lines[j].trim().to_string());
                                j += 1;
                            }
                            meta.insert(key, combined.join(" "));
                            i = j;
                            continue;
                        }
                    }
                }
                i += 1;
            }
            let body = lines[end_idx + 1..].join("\n").trim_start().to_string();
            return (meta, body);
        }
    }
    (meta, raw.to_string())
}

/// `skill_lookup` 도구 — `query` 로 스킬 검색.
pub fn lookup_tool(store: &SkillStore, input: &Value) -> Value {
    let query = input["query"].as_str().unwrap_or("");
    let limit = input["limit"].as_u64().unwrap_or(5) as usize;
    let hits: Vec<Value> = store
        .search(query, limit)
        .iter()
        .map(|s| {
            json!({
                "path": s.path,
                "name": s.name,
                "description": s.description,
            })
        })
        .collect();
    json!({ "matches": hits, "count": hits.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_frontmatter_supports_multiline_yaml_scalars() {
        let raw = "---\nname: multi-skill\ndescription: |\n  First line of description\n  Second line of description\ntrigger: >\n  folded one\n  folded two\n---\n# Body\nHello";
        let (meta, body) = split_frontmatter(raw);
        assert_eq!(meta.get("name").map(String::as_str), Some("multi-skill"));
        assert_eq!(
            meta.get("description").map(String::as_str),
            Some("First line of description\nSecond line of description")
        );
        assert_eq!(
            meta.get("trigger").map(String::as_str),
            Some("folded one folded two")
        );
        assert!(body.starts_with("# Body"));
    }

    fn make_skill(dir: &Path, name: &str, desc: &str, body: &str) {
        let d = dir.join(name);
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\n{body}"),
        );
    }

    #[test]
    fn loads_and_searches_skills() {
        let dir = std::env::temp_dir().join(format!("connect-skill-{}", uuid::Uuid::new_v4()));
        make_skill(&dir, "alpha", "ponytail lazy dev", "least new code wins");
        make_skill(&dir, "beta", "browser automation", "playwright steps");
        let store = SkillStore::load(&dir);
        assert_eq!(store.list().len(), 2);
        // 이름 검색.
        let hits = store.search("alpha", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "alpha");
        // 본문 검색(대소문자 무시).
        let hits2 = store.search("PONYTAIL", 5);
        assert_eq!(hits2.len(), 1);
        // 없음.
        assert!(store.search("nope-zzz", 5).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — `skill` 도구(list/read) 가 로더 경로를 탄다 (원본 RegistryTools 규칙).
    #[test]
    fn gstack_loader_lists_and_reads() {
        let dir = std::env::temp_dir().join(format!("connect-gstack-{}", uuid::Uuid::new_v4()));
        let base = dir.join("Skill").join("Gstack").join("gstack-review-code");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("SKILL.md"), "---\nname: x\n---\n# Review the change\n\nbody text").unwrap();
        // SKILL.md 없는 디렉터리는 건너뛴다.
        std::fs::create_dir_all(dir.join("Skill").join("Gstack").join("gstack-empty")).unwrap();

        let loader = GstackLoader::new(&dir);
        let listed = loader.list();
        assert_eq!(listed.len(), 1, "SKILL.md 있는 디렉터리만");
        assert_eq!(listed[0].name, "review-code", "gstack 접두어 제거 · 소문자 · 하이픈");
        assert_eq!(listed[0].title, "Review the change");

        // 이름은 원본처럼 정규화해서 찾는다.
        let (ok, r, _) = skill_tool(&loader, &json!({ "action": "read", "name": "Gstack_Review_Code" }));
        assert!(ok);
        assert!(r["body"].as_str().unwrap().contains("body text"));
        let (ok2, _, msg2) = skill_tool(&loader, &json!({ "action": "read" }));
        assert!(!ok2 && msg2.contains("name is required"));
        let (ok3, _, _) = skill_tool(&loader, &json!({ "action": "list" }));
        assert!(ok3);
        let (ok4, _, msg4) = skill_tool(&loader, &json!({ "action": "bogus" }));
        assert!(!ok4 && msg4.contains("Use list or read"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_tool_returns_matches() {
        let dir = std::env::temp_dir().join(format!("connect-skill2-{}", uuid::Uuid::new_v4()));
        make_skill(&dir, "gamma", "excel workflow", "sheet handling");
        let store = SkillStore::load(&dir);
        let r = lookup_tool(&store, &json!({ "query": "excel" }));
        assert_eq!(r["count"], 1);
        assert_eq!(r["matches"][0]["name"], "gamma");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
