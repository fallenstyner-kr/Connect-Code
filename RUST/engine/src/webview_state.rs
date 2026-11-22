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
                text: "AUTO 모드 + 비대화형 환경 — 승인 카드 없이 실행됩니다. 민감 작업은 주의하세요."
                    .to_string(),
            }
        } else if auto_mode {
            AutoModeWarning {
                show: true,
                text: "AUTO 모드 — 비비평적·비민감 작업은 승인 없이 실행됩니다.".to_string(),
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
        assert!(both.text.contains("비대화형"));
        assert!(both.to_event().is_some());
        let auto_only = AutoModeWarning::evaluate(true, false);
        assert!(auto_only.show);
        let none = AutoModeWarning::evaluate(false, false);
        assert!(!none.show);
        assert!(none.to_event().is_none());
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
