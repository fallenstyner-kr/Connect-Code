//! 작업 폴더가 가져온 실행 항목(명령 훅 · MCP 서버)의 승인.
//!
//! 저장소 안의 파일만으로 프로세스가 뜨면 "폴더를 여는 것"이 곧 "코드를 실행하는 것"이 된다.
//! 그런 항목은 사용자가 승인한 것만 실행하며, 승인은 **사용자 데이터 폴더**에만 저장한다 —
//! 작업 폴더가 스스로를 승인할 수 없다.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

const STORE_FILE: &str = "exec-trust.json";

/// 실행 항목 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecKind {
    Hook,
    McpServer,
    /// 작업 폴더에 든 실행 파일 · 네이티브 라이브러리를 쓰는 도구.
    LocalProgram,
    /// 작업 폴더의 빌드 스크립트를 실행하는 언어 서버.
    LanguageServer,
    /// 작업 폴더가 가져온 플러그인의 실행 어댑터.
    PluginTool,
    /// 작업 폴더의 스킬이 띄우는 MCP 서버.
    SkillMcp,
    /// 대화와 자격 증명이 갈 곳을 정하는 작업 폴더의 에이전트 설정.
    AgentServers,
}

impl ExecKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ExecKind::Hook => "hook",
            ExecKind::McpServer => "mcp-server",
            ExecKind::LocalProgram => "local-program",
            ExecKind::LanguageServer => "language-server",
            ExecKind::PluginTool => "plugin-tool",
            ExecKind::SkillMcp => "skill-mcp",
            ExecKind::AgentServers => "agent-servers",
        }
    }
}

/// 승인 대상 하나 — 카드와 저장소가 같은 내용을 본다.
#[derive(Debug, Clone)]
pub struct ExecItem {
    pub kind: ExecKind,
    /// 사람이 읽을 이름 (이벤트 이름 · 서버 이름).
    pub label: String,
    /// 실제로 실행되는 것 (명령 전문 · 명령 + 인자).
    pub detail: String,
    /// 이 항목을 정의한 파일.
    pub source: String,
    /// 실행 내용의 지문 — 내용이 바뀌면 다시 묻는다.
    pub fingerprint: String,
}

impl ExecItem {
    /// `parts` 는 실행 결과를 바꾸는 모든 값(명령 · 인자 · 환경 · 주소 등)이다.
    pub fn new(kind: ExecKind, label: &str, detail: &str, source: &str, parts: &[&str]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(kind.as_str().as_bytes());
        for part in parts {
            // 길이를 함께 넣어 경계가 달라도 같은 지문이 되는 일을 막는다.
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part.as_bytes());
        }
        let fingerprint = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        ExecItem {
            kind,
            label: label.to_string(),
            detail: detail.to_string(),
            source: source.to_string(),
            fingerprint,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TrustEntry {
    workspace: String,
    fingerprint: String,
    kind: String,
    detail: String,
    approved_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct TrustDoc {
    entries: Vec<TrustEntry>,
}

/// 승인 저장소 (`<데이터 루트>/exec-trust.json`).
pub struct ExecTrust {
    path: PathBuf,
    doc: TrustDoc,
}

impl ExecTrust {
    pub fn load() -> Self {
        Self::load_from(crate::session::data_root().join(STORE_FILE))
    }

    /// 읽을 수 없거나 깨진 파일은 "승인 없음" 으로 본다.
    pub fn load_from(path: PathBuf) -> Self {
        let doc = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default();
        ExecTrust { path, doc }
    }

    pub fn is_trusted(&self, workspace: &Path, item: &ExecItem) -> bool {
        let key = workspace_key(workspace);
        self.doc
            .entries
            .iter()
            .any(|e| e.workspace == key && e.fingerprint == item.fingerprint)
    }

    /// 승인을 기록한다 (저장은 `save`).
    pub fn trust(&mut self, workspace: &Path, item: &ExecItem) {
        if self.is_trusted(workspace, item) {
            return;
        }
        let approved_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.doc.entries.push(TrustEntry {
            workspace: workspace_key(workspace),
            fingerprint: item.fingerprint.clone(),
            kind: item.kind.as_str().to_string(),
            detail: item.detail.clone(),
            approved_at,
        });
    }

    /// 이 작업 폴더의 승인을 모두 지우고 지운 수를 돌려준다.
    pub fn untrust_workspace(&mut self, workspace: &Path) -> usize {
        let key = workspace_key(workspace);
        let before = self.doc.entries.len();
        self.doc.entries.retain(|e| e.workspace != key);
        before - self.doc.entries.len()
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(&self.doc)?;
        let tmp = self.path.with_extension(format!("json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, raw)?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// 경로를 비교 가능한 형태로 — 있으면 실제 경로, 없으면 `.`/`..` 만 정리한다.
fn comparable(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
        out
    });
    let text = resolved.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text).trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

pub(crate) fn workspace_key(workspace: &Path) -> String {
    comparable(workspace)
}

/// `candidate` 가 작업 폴더 안(또는 작업 폴더 자체)인가. 상대 경로는 작업 폴더 기준이다.
pub fn is_inside(workspace: &Path, candidate: &Path) -> bool {
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        workspace.join(candidate)
    };
    let root = comparable(workspace);
    let target = comparable(&absolute);
    target == root || target.starts_with(&format!("{root}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-exectrust-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn approval_is_per_workspace_and_per_content() {
        let dir = tmp("scope");
        let (ws_a, ws_b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        let item = ExecItem::new(ExecKind::Hook, "userPromptSubmit", "echo 1", "x.json", &["userPromptSubmit", "echo 1"]);
        let changed = ExecItem::new(ExecKind::Hook, "userPromptSubmit", "echo 2", "x.json", &["userPromptSubmit", "echo 2"]);

        let mut store = ExecTrust::load_from(dir.join(STORE_FILE));
        assert!(!store.is_trusted(&ws_a, &item));
        store.trust(&ws_a, &item);
        store.save().unwrap();

        let reloaded = ExecTrust::load_from(dir.join(STORE_FILE));
        assert!(reloaded.is_trusted(&ws_a, &item));
        assert!(!reloaded.is_trusted(&ws_b, &item), "다른 폴더에는 적용되지 않는다");
        assert!(!reloaded.is_trusted(&ws_a, &changed), "내용이 바뀌면 다시 묻는다");

        let mut store = reloaded;
        assert_eq!(store.untrust_workspace(&ws_a), 1);
        assert!(!store.is_trusted(&ws_a, &item));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_separates_part_boundaries() {
        let a = ExecItem::new(ExecKind::McpServer, "s", "", "", &["ab", "c"]);
        let b = ExecItem::new(ExecKind::McpServer, "s", "", "", &["a", "bc"]);
        assert_ne!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn inside_check_handles_relative_and_parent_paths() {
        let dir = tmp("inside");
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        assert!(is_inside(&ws, Path::new("sub")));
        assert!(is_inside(&ws, &ws));
        assert!(is_inside(&ws, &ws.join(".mcp.json")));
        assert!(!is_inside(&ws, &dir.join("ws-other")));
        assert!(!is_inside(&ws, Path::new("../outside")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
