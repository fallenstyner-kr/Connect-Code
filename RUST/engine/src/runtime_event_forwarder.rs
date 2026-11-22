//! RuntimeEventForwarder — 런타임 이벤트를 웹뷰로 전달.
//!
//! 원본 `src/ui/host/RuntimeEventForwarder.ts` 의 핵심. 엔진의 런타임 이벤트를
//! 웹뷰 프로토콜 메시지로 변환하여 전달한다.

use crate::webview::WebviewRenderer;
use crate::webview_state::{AutoModeWarning, ConfigWriteScope, ThinkModeViewState};
use serde_json::{json, Value};
use std::io::Write;

/// 런타임 이벤트 포워더 — 엔진 이벤트를 웹뷰로 전달.
pub struct RuntimeEventForwarder {
    renderer: WebviewRenderer,
}

impl RuntimeEventForwarder {
    pub fn new(renderer: WebviewRenderer) -> Self {
        RuntimeEventForwarder { renderer }
    }

    fn write(&mut self, message: Value) {
        let line = message.to_string();
        let _ = std::io::stdout().write_all(line.as_bytes());
        let _ = std::io::stdout().write_all(b"\n");
        let _ = std::io::stdout().flush();
    }

    /// think 모드 상태 전달 — 원본 `RuntimeEventForwarder.onThinkModeState`.
    pub fn on_think_mode_state(&mut self, enabled: bool) {
        let state = ThinkModeViewState::from_setting(if enabled { "on" } else { "off" });
        self.write(state.to_event());
    }

    /// AUTO 모드 경고 전달 — 원본 `RuntimeEventForwarder.onAutoModeWarning`.
    pub fn on_auto_mode_warning(&mut self, auto_mode: bool, non_interactive: bool) {
        let warning = AutoModeWarning::evaluate(auto_mode, non_interactive);
        if let Some(event) = warning.to_event() {
            self.write(event);
        }
    }

    /// 설정 쓰기 범위 전달 — 원본 `RuntimeEventForwarder.onConfigWriteScope`.
    pub fn on_config_write_scope(&mut self) {
        let scope = ConfigWriteScope::default_scope();
        self.write(scope.to_event());
    }

    /// 엔진 이벤트 전달 — 원본 `RuntimeEventForwarder.forward`.
    pub fn forward(&mut self, event: &Value) {
        self.renderer.event(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    #[test]
    fn runtime_event_forwarder_think_mode() {
        let settings = Settings::default();
        let renderer = WebviewRenderer::new(&settings, &None);
        let mut forwarder = RuntimeEventForwarder::new(renderer);
        forwarder.on_think_mode_state(true);
        forwarder.on_think_mode_state(false);
    }

    #[test]
    fn runtime_event_forwarder_auto_mode_warning() {
        let settings = Settings::default();
        let renderer = WebviewRenderer::new(&settings, &None);
        let mut forwarder = RuntimeEventForwarder::new(renderer);
        forwarder.on_auto_mode_warning(true, true);
        forwarder.on_auto_mode_warning(true, false);
        forwarder.on_auto_mode_warning(false, false);
    }

    #[test]
    fn runtime_event_forwarder_config_write_scope() {
        let settings = Settings::default();
        let renderer = WebviewRenderer::new(&settings, &None);
        let mut forwarder = RuntimeEventForwarder::new(renderer);
        forwarder.on_config_write_scope();
    }
}