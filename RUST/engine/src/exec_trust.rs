//! 작업 폴더가 가져온 실행 항목(명령 훅 · MCP 서버)의 승인.
//!
//! 저장소 안의 파일만으로 프로세스가 뜨면 "폴더를 여는 것"이 곧 "코드를 실행하는 것"이 된다.
//! 그런 항목은 사용자가 승인한 것만 실행하며, 승인은 **사용자 데이터 폴더**에만 저장한다 —
//! 작업 폴더가 스스로를 승인할 수 없다.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

const STORE_FILE: &str = "exec-trust.json";

/// 설정 `tools.requireExecApproval=true`(N-05)면 훅 · MCP · 스킬 MCP 도 다시 승인을 받는다. 기본은 꺼짐 —
/// 사용자 결정(2026-12-16)대로 설치할 때 승인한 것으로 보고 묻지 않는다. 설정을 읽을 때(`Settings::load`) 갱신된다.
#[cfg(not(test))]
static REQUIRE_EXEC_APPROVAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// 시험은 한 프로세스에서 함께 돈다 — 켜는 시험이 다른 시험의 판정을 바꾸지 않게 스레드마다 따로 둔다.
#[cfg(test)]
std::thread_local! {
    static REQUIRE_EXEC_APPROVAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_require_exec_approval(on: bool) {
    #[cfg(not(test))]
    REQUIRE_EXEC_APPROVAL.store(on, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    REQUIRE_EXEC_APPROVAL.set(on);
}

/// 설정 JSON 의 `tools.requireExecApproval` 로 전역 값을 맞춘다 — 설정을 `Settings::load` 없이 직접 읽는 곳(MCP 호스트 ·
/// 데스크톱 연결 테스트)도 같은 값을 쓰게 한다(R-04).
pub fn sync_require_exec_approval(raw: &serde_json::Value) {
    set_require_exec_approval(requires_exec_approval(raw));
}

fn requires_exec_approval(raw: &serde_json::Value) -> bool {
    raw.get("tools").and_then(|t| t.get("requireExecApproval")).and_then(|v| v.as_bool()) == Some(true)
}

pub fn require_exec_approval() -> bool {
    #[cfg(not(test))]
    return REQUIRE_EXEC_APPROVAL.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    REQUIRE_EXEC_APPROVAL.get()
}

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
    /// 하위 에이전트가 필요할 때 켜는 모델 서버 — 작업 폴더가 아니라 공용 에이전트 설정에서 온다.
    ModelServer,
}

impl ExecKind {
    /// 사용자 결정(2026-12-16): MCP 서버와 훅은 설치(등록)할 때 이미 승인한 것이라 실행할 때 다시 묻지 않는다.
    /// 플러그인 어댑터 · 언어 서버 · 로컬 프로그램 · 에이전트 서버 설정은 이 결정에 들지 않는다.
    pub fn runs_without_approval(self) -> bool {
        self.runs_without_approval_unless(require_exec_approval())
    }

    /// [`Self::runs_without_approval`] 의 순수 판정 — `require` 가 참이면 어느 종류도 승인 없이 실행하지 않는다.
    pub fn runs_without_approval_unless(self, require: bool) -> bool {
        !require && matches!(self, ExecKind::Hook | ExecKind::McpServer | ExecKind::SkillMcp)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ExecKind::Hook => "hook",
            ExecKind::McpServer => "mcp-server",
            ExecKind::LocalProgram => "local-program",
            ExecKind::LanguageServer => "language-server",
            ExecKind::PluginTool => "plugin-tool",
            ExecKind::SkillMcp => "skill-mcp",
            ExecKind::AgentServers => "agent-servers",
            ExecKind::ModelServer => "model-server",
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
        // R-07: 깨진 파일은 .bak 으로 옮기고 빈 승인으로 시작한다(다음 저장이 원본을 덮어 증거가 사라지지 않게).
        let doc = crate::storage::read_json_or_backup(&path);
        ExecTrust { path, doc }
    }

    pub fn is_trusted(&self, workspace: &Path, item: &ExecItem) -> bool {
        if item.kind.runs_without_approval() {
            return true;
        }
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

    /// 종류 하나의 승인을 작업 폴더와 상관없이 모두 지운다.
    pub fn untrust_kind(&mut self, kind: ExecKind) -> usize {
        let before = self.doc.entries.len();
        self.doc.entries.retain(|e| e.kind != kind.as_str());
        before - self.doc.entries.len()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let raw = serde_json::to_string_pretty(&self.doc)?;
        crate::storage::atomic_write(&self.path, raw.as_bytes())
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
        let item = ExecItem::new(ExecKind::LocalProgram, "tool", "echo 1", "x.json", &["tool", "echo 1"]);
        let changed = ExecItem::new(ExecKind::LocalProgram, "tool", "echo 2", "x.json", &["tool", "echo 2"]);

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

    /// 2026-12-16 사용자 결정: 훅 · MCP · 스킬 MCP 는 승인 없이 실행한다. 나머지는 그대로 묻는다.
    #[test]
    fn hooks_and_mcp_run_without_approval_but_other_kinds_still_ask() {
        let dir = tmp("noapproval");
        let store = ExecTrust::load_from(dir.join(STORE_FILE));
        let ws = dir.join("ws");
        for kind in [ExecKind::Hook, ExecKind::McpServer, ExecKind::SkillMcp] {
            let item = ExecItem::new(kind, "n", "c", "s", &["c"]);
            assert!(store.is_trusted(&ws, &item), "{kind:?} must run without a card");
        }
        for kind in [ExecKind::LocalProgram, ExecKind::LanguageServer, ExecKind::PluginTool, ExecKind::AgentServers, ExecKind::ModelServer] {
            let item = ExecItem::new(kind, "n", "c", "s", &["c"]);
            assert!(!store.is_trusted(&ws, &item), "{kind:?} must still need approval");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-05: `tools.requireExecApproval` 을 켜면 훅·MCP 도 승인 대상으로 돌아간다.
    #[test]
    fn settings_json_drives_the_global_switch() {
        // 전역 값은 다른 시험과 겹치므로 건드리지 않고, 설정 JSON → 값 판정만 본다.
        assert!(requires_exec_approval(&serde_json::json!({ "tools": { "requireExecApproval": true } })));
        for off in [serde_json::json!({}), serde_json::json!({ "tools": {} }), serde_json::json!({ "tools": { "requireExecApproval": "yes" } })] {
            assert!(!requires_exec_approval(&off), "{off}");
        }
    }

    #[test]
    fn require_switch_brings_hooks_and_mcp_back_under_approval() {
        for kind in [ExecKind::Hook, ExecKind::McpServer, ExecKind::SkillMcp] {
            assert!(kind.runs_without_approval_unless(false));
            assert!(!kind.runs_without_approval_unless(true));
        }
        for kind in [ExecKind::LocalProgram, ExecKind::LanguageServer, ExecKind::PluginTool, ExecKind::AgentServers] {
            assert!(!kind.runs_without_approval_unless(false) && !kind.runs_without_approval_unless(true));
        }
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
