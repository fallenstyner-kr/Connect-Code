//! 웹뷰 상태 — 원본 `src/webview` 의 `ThinkModeViewState` · `AutoModeWarning` · `ConfigWriteScope` 핵심.
//!
//! 웹뷰에 노출하는 **상태·경고·설정 스코프**를 구성한다:
//! - `ThinkModeViewState` — think 모드 표시(켜짐/꺼짐 + 지시문).
//! - `AutoModeWarning` — AUTO 모드 경고(비대화형·권한 스킵 안내).
//! - `ConfigWriteScope` — 설정 쓰기 범위(어떤 설정 키가 쓰기 가능).
//!
//! `webview.rs`(렌더러) 와 별개로 자기 완결적·테스트 가능하다.

use serde_json::{json, Value};

/// think 모드 상태 — 원본 `ThinkModeViewState`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ThinkModeViewState {
    pub enabled: bool,
    /// 켜져 있으면 지시문, 꺼져 있으면 빈 문자열.
    pub directive: String,
}

impl ThinkModeViewState {
    /// `think` 설정 값 → 상태.
    pub fn from_setting(think: &str) -> Self {
        let enabled = matches!(think, "on" | "think");
        ThinkModeViewState {
            enabled,
            directive: if enabled {
                "단계별로 추론한 뒤 답해 주세요.".to_string()
            } else {
                String::new()
            },
        }
    }

    /// 웹뷰 이벤트 페이로드.
    pub fn to_event(&self) -> Value {
        json!({
            "type": "think-mode-state",
            "enabled": self.enabled,
            "directive": self.directive,
        })
    }
}

/// AUTO 모드 경고 — 원본 `AutoModeWarning`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AutoModeWarning {
    pub show: bool,
    pub text: String,
}

impl AutoModeWarning {
    /// AUTO 모드 + 비대화형 환경이면 경고를 낸다.
    /// `auto_mode`: 설정의 run mode 가 AUTO 인지.
    /// `non_interactive`: CI/비대화형 신호가 있는가.
    pub fn evaluate(auto_mode: bool, non_interactive: bool) -> Self {
        if auto_mode && non_interactive {
            AutoModeWarning {
                show: true,
                // 39차 QA BUG-005 — 영어 환경의 CLI 에서도 한국어였다.
                text: crate::i18n::tr(
                    "AUTO 모드 + 비대화형 환경 — 삭제·민감 파일·작업공간 밖·위험 명령을 포함한 모든 권한이 승인 없이 실행됩니다. 작업공간 밖의 변경은 되돌리기로 복구되지 않을 수 있습니다.",
                    "AUTO mode in a non-interactive environment — every permission, including deletions, sensitive files, paths outside the workspace and risky commands, runs without approval. Changes outside the workspace may not be recoverable with Undo.",
                ),
            }
        } else if auto_mode {
            AutoModeWarning {
                show: true,
                text: crate::i18n::tr(
                    "AUTO 모드 — 삭제·민감 파일·작업공간 밖·위험 명령을 포함한 모든 권한이 승인 없이 실행됩니다. 작업공간 밖의 변경은 되돌리기로 복구되지 않을 수 있습니다.",
                    "AUTO mode — every permission, including deletions, sensitive files, paths outside the workspace and risky commands, runs without approval. Changes outside the workspace may not be recoverable with Undo.",
                ),
            }
        } else {
            AutoModeWarning {
                show: false,
                text: String::new(),
            }
        }
    }

    /// 웹뷰 이벤트 페이로드(경고가 없으면 `None`).
    pub fn to_event(&self) -> Option<Value> {
        if self.show {
            Some(json!({
                "type": "auto-mode-warning",
                "text": self.text,
            }))
        } else {
            None
        }
    }
}

/// EDIT · MULTI-EDIT 모드를 승인할 사람이 없는 환경(CLI 파이프·CI)에서 쓸 때의 안내 — plan/09 W-4.
///
/// 승인 카드에 답할 수 없으므로 `permissions.defaultAction`(기본 auto)이 일반 쓰기를 자동 허용하고,
/// 삭제 · 작업공간 밖 쓰기 · 민감 경로는 막는다. 동작은 그대로 두고 사실만 알린다.
pub fn edit_mode_headless_notice(edit_like_mode: bool, non_interactive: bool) -> Option<String> {
    if !(edit_like_mode && non_interactive) {
        return None;
    }
    Some(crate::i18n::tr(
        "EDIT 모드 + 비대화형 환경 — 승인할 사람이 없어 일반 파일 쓰기는 자동 허용되고, 삭제·작업공간 밖 쓰기·민감 경로는 거부됩니다.",
        "EDIT mode in a non-interactive environment — with nobody to approve, ordinary file writes are allowed automatically while deletes, writes outside the workspace and sensitive paths are denied.",
    ))
}

/// 설정 쓰기 범위 — 원본 `ConfigWriteScope`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ConfigWriteScope {
    /// 쓰기 가능한 설정 키(정렬).
    pub writable: Vec<String>,
}

impl ConfigWriteScope {
    /// 쓰기 가능한 핵심 키 — 원본 `ConfigWriteScope.WRITABLE_KEYS`.
    pub const WRITABLE_KEYS: &'static [&'static str] = &[
        "engine",
        "baseUrl",
        "model",
        "permissionMode",
        "mode",
        "maxIterations",
        "temperature",
        "maxTokens",
        "maxContextFiles",
    ];

    pub fn default_scope() -> Self {
        ConfigWriteScope {
            writable: Self::WRITABLE_KEYS.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// `key` 가 쓰기 가능한지.
    pub fn can_write(&self, key: &str) -> bool {
        self.writable.iter().any(|k| k == key)
    }

    /// 웹뷰 페이로드.
    pub fn to_event(&self) -> Value {
        json!({
            "type": "config-write-scope",
            "writable": self.writable,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_mode_state() {
        let on = ThinkModeViewState::from_setting("on");
        assert!(on.enabled);
        assert!(!on.directive.is_empty());
        assert_eq!(on.to_event()["enabled"], true);
        let off = ThinkModeViewState::from_setting("off");
        assert!(!off.enabled);
        assert_eq!(off.directive, "");
    }

    #[test]
    fn auto_mode_warning() {
        let both = AutoModeWarning::evaluate(true, true);
        assert!(both.show);
        assert!(both.text.contains("비대화형") || both.text.contains("non-interactive"), "{}", both.text);
        // 39차 BUG-005 — 문구는 UI 언어를 따른다.
        assert!(both.text.contains(&crate::i18n::tr("비대화형", "non-interactive")), "{}", both.text);
        assert!(both.to_event().is_some());
        let auto_only = AutoModeWarning::evaluate(true, false);
        assert!(auto_only.show);
        // plan/42: AUTO 는 모든 권한을 묻지 않는다 — 예전의 "비민감 작업만" 문구는 거짓이 됐다.
        let all_ko = "모든 권한";
        let all_en = "every permission";
        for w in [&both, &auto_only] {
            assert!(w.text.contains(all_ko) || w.text.contains(all_en), "{}", w.text);
            assert!(!w.text.contains("비비평적") && !w.text.contains("non-critical"), "{}", w.text);
        }
        let none = AutoModeWarning::evaluate(false, false);
        assert!(!none.show);
        assert!(none.to_event().is_none());
    }

    #[test]
    fn edit_mode_headless_notice_only_when_nobody_can_approve() {
        assert!(edit_mode_headless_notice(true, true).is_some());
        assert!(edit_mode_headless_notice(true, false).is_none());
        assert!(edit_mode_headless_notice(false, true).is_none());
    }

    #[test]
    fn config_write_scope() {
        let s = ConfigWriteScope::default_scope();
        assert!(s.can_write("model"));
        assert!(s.can_write("permissionMode"));
        assert!(!s.can_write("apiKey"));
        assert_eq!(s.writable.len(), 9);
        assert_eq!(s.to_event()["writable"].as_array().unwrap().len(), 9);
    }
}
