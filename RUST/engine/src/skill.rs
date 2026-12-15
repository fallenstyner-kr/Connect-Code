//! 동봉 gstack 워크플로 스킬 — `skill` 도구가 쓴다. 작업공간 `SKILL.md` 검색은 `p11_runtime::SkillIndex` 가 한다.

use serde_json::{json, Value};
use std::path::Path;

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
    /// `skills.disabled` — 소문자 이름.
    disabled: Vec<String>,
}

impl GstackLoader {
    pub fn new(root: &Path) -> Self {
        GstackLoader {
            root: root.to_path_buf(),
            disabled: Vec::new(),
        }
    }

    pub fn without(mut self, disabled: &[String]) -> Self {
        self.disabled = disabled.iter().map(|n| n.trim().to_lowercase()).collect();
        self
    }

    /// 상한 안에서 읽고, 끈 스킬과 `disable-model-invocation` 스킬은 없는 것으로 친다(`skill` 도구는 모델이 부른다).
    fn read(&self, dir_name: &str, file: &Path) -> Option<GstackSkill> {
        let body = crate::p11_runtime::read_skill_text(file).ok()?;
        let meta = crate::p11_runtime::parse_skill(&body, &file.to_string_lossy());
        let name = slash_name(dir_name);
        let off = |n: &str| self.disabled.contains(&n.trim().to_lowercase());
        if off(&name)
            || off(dir_name)
            || crate::p11_runtime::frontmatter_disables_model_invocation(&body)
            || meta.is_some_and(|m| m.disable_model_invocation || off(&m.name))
        {
            return None;
        }
        Some(GstackSkill { name, title: title_from(&body, dir_name), path: file.to_string_lossy().into_owned(), body })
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
                self.read(&e.file_name().to_string_lossy(), &e.path().join("SKILL.md"))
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
                if let Some(skill) = self.read(name, &direct) {
                    return Some(skill);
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

/// 첫 `# ` 제목 — frontmatter 안의 YAML `# ` 주석은 건너뛴다.
fn title_from(body: &str, fallback: &str) -> String {
    let raw = body.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = raw.split('\n').collect();
    let start = if lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        lines[1..]
            .iter()
            .position(|l| l.trim() == "---")
            .map(|end| end + 2)
            .unwrap_or(0)
    } else {
        0
    };
    lines[start..]
        .iter()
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

#[cfg(test)]
mod tests {
    use super::*;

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
        // 끈 스킬 · 모델에게 숨긴 스킬은 목록에도 읽기에도 없다.
        assert!(GstackLoader::new(&dir).without(&["X".into()]).get("review-code").is_none());
        std::fs::write(base.join("SKILL.md"), "---\ndisable-model-invocation: true\n---\nbody").unwrap();
        assert!(loader.list().is_empty() && loader.get("gstack-review-code").is_none());
        // 본문이 비어도 disable-model-invocation: true 면 숨겨진다.
        std::fs::write(base.join("SKILL.md"), "---\n# YAML comment title\ndisable-model-invocation: true\n---\n").unwrap();
        assert!(loader.list().is_empty() && loader.get("gstack-review-code").is_none());
        // frontmatter 안의 `# YAML comment` 는 제목으로 잡히지 않는다.
        std::fs::write(base.join("SKILL.md"), "---\n# YAML comment\nname: y\n---\n# Real Title\nbody").unwrap();
        assert_eq!(loader.get("gstack-review-code").unwrap().title, "Real Title");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
