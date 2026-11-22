//! VS Code 호스트 — 원본 `vs2022/ConnectCode.Vs2022/Engine/` 의 C# 호스트 구성 요소 핵심.
//!
//! 원본 C# 호스트는 .NET 기반이라 직접 이식할 수 없으므로, **기능 동등**한
//! Rust 구현으로 재구성한다. `host.rs`(EngineLocator·ControlFile·EngineStderr)에
//! 이어 이 모듈이 나머지 C# 호스트 책임을 담당한다:
//!
//! - `WebviewAssets` — 웹뷰 정적 자산(index.html) 탐색·로드.
//! - `UiHtmlLoader` — UI HTML 로드 + asset base 주입(원본 `UiHtmlLoader`).
//! - `SelectionPrompt` — 에디터 선택 범위 → 프롬프트(원본 `SelectionPrompt`,
//!   VS Code "선택 범위 보내기").
//! - `ToolSettings` — 도구 옵션 레지스트리(원본 `ToolSettings.generated.cs` +
//!   generate 스크립트). 호스트 UI 가 도구 목록·권한·설명 을 받는다.
//! - `HostOptions` — 위 구성을 묶은 호스트 옵션(원본 `Options`).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 웹뷰 정적 자산 — 원본 `WebviewAssets`.
pub struct WebviewAssets {
    /// `index.html` 경로.
    pub index_html: PathBuf,
    /// 자산 디렉터리.
    pub dir: PathBuf,
}

impl WebviewAssets {
    /// `webview/` 폴더의 자산을 연다 — 원본 `WebviewAssets.Locate`.
    /// `root` 는 엔진 루트(`webview/` 의 부모).
    pub fn locate(root: &Path) -> Self {
        let dir = root.join("webview");
        WebviewAssets {
            index_html: dir.join("index.html"),
            dir,
        }
    }

    /// `index.html` 존재 여부.
    pub fn is_present(&self) -> bool {
        self.index_html.is_file()
    }

    /// `index.html` 내용 로드 — 원본 `WebviewAssets.LoadHtml`.
    pub fn load_html(&self) -> std::io::Result<String> {
        std::fs::read_to_string(&self.index_html)
    }

    /// 자산 목록 — 원본 `WebviewAssets.List`.
    pub fn asset_files(&self) -> Vec<String> {
        std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }
}

/// UI HTML 로더 — 원본 `UiHtmlLoader`.
pub struct UiHtmlLoader {
    assets: WebviewAssets,
}

impl UiHtmlLoader {
    pub fn new(root: &Path) -> Self {
        UiHtmlLoader {
            assets: WebviewAssets::locate(root),
        }
    }

    /// UI HTML 로드 + asset base 주입 — 원본 `UiHtmlLoader.Load`.
    /// `asset_base` 는 정적 자산의 기준 URL. `__ASSET_BASE__` 를 치환한다.
    pub fn load(&self, asset_base: &str) -> std::io::Result<String> {
        let html = self.assets.load_html()?;
        Ok(html.replace("__ASSET_BASE__", asset_base))
    }

    /// asset base 주입 없이 원문.
    pub fn load_raw(&self) -> std::io::Result<String> {
        self.assets.load_html()
    }
}

/// 선택 범위 프롬프트 — 원본 `SelectionPrompt`.
/// VS Code 의 "선택 범위를 채팅으로 보내기" 를 재구성한다.
pub struct SelectionPrompt {
    /// 선택된 텍스트.
    pub text: String,
    /// 파일 경로(상대).
    pub file_path: String,
    /// 시작 줄(1-based).
    pub start_line: u32,
    /// 끝 줄(1-based).
    pub end_line: u32,
}

impl SelectionPrompt {
    /// 선택 범위 → 프롬프트 — 원본 `SelectionPrompt.Build`.
    /// 파일·위치 맥락을 붙여 모델이 바로 작업할 수 있게 한다.
    pub fn build(&self) -> String {
        let range = if self.start_line == self.end_line {
            format!("{}줄", self.start_line)
        } else {
            format!("{}~{}줄", self.start_line, self.end_line)
        };
        format!(
            "다음 파일의 선택된 코드에 대해 작업해 주세요.\n\n파일: {}\n위치: {}\n\n```\n{}\n```",
            self.file_path, range, self.text
        )
    }

    /// 선택 범위가 비어 있으면 `None`.
    pub fn from_selection(text: &str, file_path: &str, start_line: u32, end_line: u32) -> Option<Self> {
        if text.trim().is_empty() {
            return None;
        }
        Some(SelectionPrompt {
            text: text.to_string(),
            file_path: file_path.to_string(),
            start_line,
            end_line,
        })
    }
}

/// 도구 옵션 — 원본 `ToolSettings.generated.cs` 의 한 항목.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ToolSetting {
    pub name: String,
    pub description: String,
    pub permission: String,
    /// alias 목록.
    pub aliases: Vec<String>,
    /// 필수 파라미터.
    pub required: Vec<String>,
}

/// 도구 옵션 레지스트리 — 원본 `ToolSettings` + generate 스크립트.
pub struct ToolSettings {
    pub tools: Vec<ToolSetting>,
}

impl ToolSettings {
    /// 현재 엔진의 도구 스펙에서 옵션을 생성한다 — 원본 generate 스크립트.
    pub fn generate() -> Self {
        let specs: Vec<crate::tools::ToolSpec> = crate::tools::base_specs()
            .into_iter()
            .chain(crate::tools::lsp_specs())
            .chain(crate::tools::ast_grep_specs())
            .chain(crate::tools::web_search_specs())
            .chain(crate::tools::delegate_task_specs())
            .chain(crate::tools::office_specs())
            .chain(crate::tools::cowork_specs())
            .chain(crate::tools::context_specs())
            .chain(crate::tools::worker_specs())
            .chain(crate::tools::brain_specs())
            .collect();
        let tools = specs
            .into_iter()
            .map(|s| ToolSetting {
                name: s.name,
                description: s.description,
                permission: s.permission,
                aliases: s.aliases,
                required: s.required,
            })
            .collect();
        ToolSettings { tools }
    }

    /// `name` 도구 옵션 조회.
    pub fn get(&self, name: &str) -> Option<&ToolSetting> {
        self.tools.iter().find(|t| t.name == name)
    }

    /// 옵션 JSON — 원본 `Options` 가 호스트 UI 에 주는 페이로드.
    pub fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "count": self.tools.len(),
            "tools": self.tools.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "permission": t.permission,
                "aliases": t.aliases,
                "required": t.required,
            })).collect::<Vec<_>>(),
        })
    }
}

/// 호스트 옵션 — 원본 `Options`. 위 구성을 묶는다.
pub struct HostOptions {
    pub assets: WebviewAssets,
    pub tool_settings: ToolSettings,
}

impl HostOptions {
    pub fn new(root: &Path) -> Self {
        HostOptions {
            assets: WebviewAssets::locate(root),
            tool_settings: ToolSettings::generate(),
        }
    }

    /// 호스트 옵션 요약 — 진단용.
    pub fn status(&self) -> Value {
        json!({
            "webviewPresent": self.assets.is_present(),
            "assetFiles": self.assets.asset_files(),
            "toolCount": self.tool_settings.tools.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 임시 webview 디렉터리 — index.html 생성.
    fn make_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("connect-vscode-{}", uuid::Uuid::new_v4()));
        let dir = root.join("webview");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<html>__ASSET_BASE__</html>").unwrap();
        std::fs::write(dir.join("main.css"), "body{}").unwrap();
        root
    }

    #[test]
    fn webview_assets_locate_and_load() {
        let root = make_root();
        let a = WebviewAssets::locate(&root);
        assert!(a.is_present());
        let html = a.load_html().unwrap();
        assert!(html.contains("__ASSET_BASE__"));
        let files = a.asset_files();
        assert!(files.contains(&"index.html".to_string()));
        assert!(files.contains(&"main.css".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ui_html_loader_injects_asset_base() {
        let root = make_root();
        let loader = UiHtmlLoader::new(&root);
        let html = loader.load("https://host.invalid/").unwrap();
        assert!(!html.contains("__ASSET_BASE__"));
        assert!(html.contains("https://host.invalid/"));
        let raw = loader.load_raw().unwrap();
        assert!(raw.contains("__ASSET_BASE__"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn selection_prompt_builds_context() {
        let sp = SelectionPrompt::from_selection("fn main() {}", "src/main.rs", 10, 12).unwrap();
        let p = sp.build();
        assert!(p.contains("src/main.rs"));
        assert!(p.contains("10~12줄"));
        assert!(p.contains("fn main() {}"));
    }

    #[test]
    fn selection_prompt_empty_is_none() {
        assert!(SelectionPrompt::from_selection("   ", "f.rs", 1, 1).is_none());
    }

    #[test]
    fn selection_prompt_single_line_range() {
        let sp = SelectionPrompt::from_selection("x", "f.rs", 5, 5).unwrap();
        assert!(sp.build().contains("5줄"));
    }

    #[test]
    fn tool_settings_generate_from_specs() {
        let ts = ToolSettings::generate();
        // base_specs(10) + lsp(7) + ast_grep(3) + web_search(1) + delegate(1)
        // + office(7) + cowork(6) + context(3) + worker(5) + brain(3) = 46.
        assert_eq!(ts.tools.len(), 46);
        assert!(ts.get("read_file").is_some());
        assert!(ts.get("bash").is_some());
        assert!(ts.get("brain_query").is_some());
        // 권한·설명·필수 전달.
        let bash = ts.get("bash").unwrap();
        assert_eq!(bash.permission, "execute");
        assert!(bash.required.contains(&"command".to_string()));
    }

    #[test]
    fn tool_settings_json_shape() {
        let ts = ToolSettings::generate();
        let v = ts.to_json();
        assert_eq!(v["version"], 1);
        assert_eq!(v["count"], 46);
        let arr = v["tools"].as_array().unwrap();
        assert!(arr.iter().any(|t| t["name"] == "write_file"));
    }

    #[test]
    fn host_options_status() {
        let root = make_root();
        let opts = HostOptions::new(&root);
        let s = opts.status();
        assert_eq!(s["webviewPresent"], true);
        assert_eq!(s["toolCount"], 46);
        assert!(s["assetFiles"].as_array().unwrap().len() >= 2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
