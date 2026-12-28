//! doctor — 원본 `src/cli` 의 `probeProvider()`/`doctor` 명령 핵심.
//!
//! 엔드포인트 도달 판정:
//! - `reachable` — 2xx 응답(모델 목록 포함)
//! - `unreachable` — 4xx/5xx 또는 네트워크 에러
//! - `unknown` — 판정 불가(설정 없음 등)
//!
//! 원본과 동등하게:
//! - `serverProbe` 상태 줄(`reachable`/`unreachable`/`unknown`)
//! - `preSendGate` 상태 줄(도달 시 `open`, 미도달 시 `blocked`)
//! - 설정 모델이 목록에 없는지 경고(`modelNotInList`)
//! - `optionalFeatureStatus` 5개 키
//! - 관리 `.gitignore` 줄 보고

use crate::config::Settings;
use serde_json::{json, Value};

/// 도달 판정 결과 — 원본 `probeProvider()` 의 반환.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    /// 2xx 도달 여부.
    pub reachable: bool,
    /// HTTP 상태 코드 — 네트워크 에러면 `None`.
    pub status: Option<u16>,
    /// 모델 목록 — 도달 시.
    pub models: Vec<String>,
    /// 에러 문구 — 비도달 시.
    pub error: Option<String>,
    /// 소요(ms).
    pub elapsed_ms: u64,
}

impl ProbeResult {
    /// `reachable` · `unreachable` · `unknown` — 원본 `serverProbe` 상태.
    pub fn server_probe_status(&self) -> &'static str {
        if self.reachable {
            "reachable"
        } else if self.status.is_some() {
            "unreachable"
        } else {
            "unknown"
        }
    }

    /// `open` · `blocked` — 원본 `preSendGate` 상태.
    pub fn pre_send_gate(&self) -> &'static str {
        if self.reachable {
            "open"
        } else {
            "blocked"
        }
    }

    /// 설정 모델이 목록에 없는지 — 원본 `modelNotInList` 경고.
    pub fn model_not_in_list(&self, model: &str) -> bool {
        // 목록이 비어 있으면(모델 목록을 알려 주지 않는 서버) 판단할 근거가 없다 — 경고하지 않는다.
        self.reachable && !model.is_empty() && !self.models.is_empty() && !self.models.iter().any(|m| m == model)
    }
}

/// doctor 보고서 — 원본 `doctor` 명령의 출력.
pub fn doctor_report(settings: &Settings, probe: &ProbeResult) -> Value {
    let model = settings.model.clone();
    // 원본 doctor 는 이 합성 텍스트를 쓰기 전에 calendar/agentUniversity/telegram/otel/oauth
    // 다섯 줄을 그 자격(certificate-aware) 버전으로 따로 출력한다 — 그래서 합성 텍스트에서는
    // 같은 정보를 두 번 화면에 올리지 않도록 그 키들을 걷어낸다 (원본 DOCTOR_LINES_ALREADY_PRINTED).
    let all_lines = crate::optional_feature_status::optional_feature_lines(&settings.raw);
    let optional: Vec<&String> = all_lines
        .iter()
        .filter(|l| !crate::optional_feature_status::DOCTOR_LINES_ALREADY_PRINTED.contains(&l.split(':').next().unwrap_or("")))
        .collect();
    // 관리 .gitignore 줄 — 원본 보고.
    let gitignore_lines = managed_gitignore_lines();
    // plan_skydive: 데스크톱 제어는 켠 사람에게만 상태를 보인다 — 꺼져 있으면 출력이 그대로다.
    let desktop = crate::desktop::DesktopSettings::from_settings(settings)
        .enabled
        .then(|| crate::desktop::status_line(settings, crate::desktop::configured_window(settings)));
    let mut report = json!({
        // 서버가 응답해도 설정한 모델이 목록에 없으면 정상이 아니다 — `--strict` 가 놓치던 경우(35차 BUG-040).
        "reachable": probe.reachable,
        "ok": probe.reachable && !(probe.model_not_in_list(&model) && !probe.models.is_empty()),
        "engine": settings.engine.as_str(),
        "baseUrl": settings.base_url,
        "model": model,
        "serverProbe": probe.server_probe_status(),
        "preSendGate": probe.pre_send_gate(),
        "status": probe.status,
        "elapsedMs": probe.elapsed_ms,
        "models": probe.models,
        "modelNotInList": probe.model_not_in_list(&model),
        "error": probe.error,
        "optionalFeatureStatus": optional,
        "gitignore": {
            "managed": true,
            "lines": gitignore_lines,
        },
    });
    if let Some(line) = desktop {
        report["desktop"] = json!(line);
    }
    report
}

/// 26차 QA(2026-12-06, UX-01): `--output-format tty` 로 받을 사람이 읽을 요약 — 원본
/// `CliHarness.ts::describeReachableProvider`/`probeProvider` 의 "doctor: ok"/"doctor: attention
/// - …" 헤드라인 + `provider:`/`model:` 줄 모양을 그대로 따른다(`--help` 가 이미 이 모양을
/// 약속하고 있었다 — 지금까지는 `--output-format tty` 를 줘도 doctor 는 그 값을 무시하고
/// 항상 raw JSON을 냈다). `doctor_report()` 가 만든 JSON을 다시 쓰지 않고 그 결과에서 읽기만
/// 한다 — 판단 로직이 두 곳에서 갈리지 않게.
pub fn doctor_text_summary(out: &Value) -> String {
    let ok = out["reachable"].as_bool().or_else(|| out["ok"].as_bool()).unwrap_or(false);
    let model_not_in_list = out["modelNotInList"].as_bool().unwrap_or(false);
    let model = out["model"].as_str().unwrap_or("");
    let models: Vec<&str> = out["models"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let mut lines = Vec::new();
    let headline = if !ok {
        lines.push(format!(
            "provider: unreachable - {}",
            out["error"].as_str().unwrap_or("no answer")
        ));
        "attention - the active provider did not answer".to_string()
    } else if model_not_in_list {
        let shown: Vec<&str> = models.iter().take(5).copied().collect();
        let more = if models.len() > 5 { ", …" } else { "" };
        lines.push(format!(
            "provider: reachable ({} model{})",
            models.len(),
            if models.len() == 1 { "" } else { "s" }
        ));
        lines.push(format!(
            "model: \"{model}\" is not in this endpoint's list (served: {}{more})",
            shown.join(", ")
        ));
        format!("attention - the configured model \"{model}\" is not served by this endpoint")
    } else {
        lines.push(format!(
            "provider: reachable ({} model{})",
            models.len(),
            if models.len() == 1 { "" } else { "s" }
        ));
        "ok".to_string()
    };
    let mut text = format!("doctor: {headline}\n");
    for l in lines {
        text.push_str(&l);
        text.push('\n');
    }
    text.push_str(&format!("baseUrl: {}\n", out["baseUrl"].as_str().unwrap_or("")));
    text.push_str(&format!(
        "serverProbe: {}\n",
        out["serverProbe"].as_str().unwrap_or("")
    ));
    text.push_str(&format!(
        "preSendGate: {}\n",
        out["preSendGate"].as_str().unwrap_or("")
    ));
    if let Some(line) = out["desktop"].as_str() {
        text.push_str(line);
        text.push('\n');
    }
    if let Some(a) = out.get("toolAvailability").filter(|a| a.is_object()) {
        let yn = |k: &str| if a[k].as_bool().unwrap_or(false) { "available" } else { "not available" };
        text.push_str(&format!(
            "tools: lsp {} · ast-grep {} · web search {}\n",
            yn("lsp"),
            yn("astGrep"),
            if a["webSearch"].as_bool().unwrap_or(false) { "on" } else { "off" },
        ));
    }
    text
}

/// 관리 `.gitignore` 줄 — 원본 doctor 의 보고.
pub fn managed_gitignore_lines() -> Vec<&'static str> {
    vec![
        ".connect-code/",
        "LOG/",
        "*.log",
        ".env",
        "node_modules/",
        "target/",
        "dist/",
        "forge-out/",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_judges_desktop_control_by_the_configured_window() {
        let line = |tokens: u64| {
            let mut settings = Settings::default();
            settings.base_url = "http://127.0.0.1:8000/v1".into();
            settings.raw = json!({ "desktop": { "enabled": true }, "contextWindow": { "maxTokens": tokens } });
            doctor_report(&settings, &net_unreachable())["desktop"].as_str().unwrap().to_string()
        };
        assert_ne!(line(8_192), line(128_000), "작은 창이면 쓸 수 없다고 말한다");
    }
    use crate::config::{EngineId, Settings};

    fn reachable_probe() -> ProbeResult {
        ProbeResult {
            reachable: true,
            status: Some(200),
            models: vec!["gpt-4".into(), "gpt-3.5".into()],
            error: None,
            elapsed_ms: 120,
        }
    }

    fn http_unreachable() -> ProbeResult {
        ProbeResult {
            reachable: false,
            status: Some(401),
            models: Vec::new(),
            error: Some("HTTP 401".into()),
            elapsed_ms: 80,
        }
    }

    fn net_unreachable() -> ProbeResult {
        ProbeResult {
            reachable: false,
            status: None,
            models: Vec::new(),
            error: Some("connection refused".into()),
            elapsed_ms: 5000,
        }
    }

    #[test]
    fn server_probe_status_reachable() {
        assert_eq!(reachable_probe().server_probe_status(), "reachable");
    }

    #[test]
    fn server_probe_status_unreachable_http() {
        assert_eq!(http_unreachable().server_probe_status(), "unreachable");
    }

    #[test]
    fn server_probe_status_unknown_network() {
        // 네트워크 에러(status None) — 원본은 `unknown` 으로 구분.
        assert_eq!(net_unreachable().server_probe_status(), "unknown");
    }

    #[test]
    fn pre_send_gate_open_when_reachable() {
        assert_eq!(reachable_probe().pre_send_gate(), "open");
    }

    #[test]
    fn pre_send_gate_blocked_when_not() {
        assert_eq!(http_unreachable().pre_send_gate(), "blocked");
        assert_eq!(net_unreachable().pre_send_gate(), "blocked");
    }

    /// U-4: 서버가 모델 목록을 비워 주면 판단 근거가 없다 — 경고도, 실패도 아니다.
    #[test]
    fn empty_model_list_is_not_a_model_not_in_list_warning() {
        let mut p = reachable_probe();
        p.models.clear();
        assert!(!p.model_not_in_list("gpt-4"));
    }

    #[test]
    fn model_not_in_list_warns() {
        let p = reachable_probe();
        assert!(p.model_not_in_list("claude-3"));
        assert!(!p.model_not_in_list("gpt-4"));
        // 비도달이면 경고 안 함.
        assert!(!http_unreachable().model_not_in_list("gpt-4"));
    }

    #[test]
    fn doctor_report_shape() {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "http://localhost:11434/v1".into();
        s.model = "gpt-4".into();
        let r = doctor_report(&s, &reachable_probe());
        assert_eq!(r["serverProbe"], "reachable");
        assert_eq!(r["preSendGate"], "open");
        assert_eq!(r["modelNotInList"], false);
        // 원본 규칙: 이 5개 키는 doctor 가 따로 출력하므로 합성 텍스트에서 걸러진다.
        let lines = r["optionalFeatureStatus"].as_array().unwrap();
        assert_eq!(lines.len(), 7, "12줄 중 calendar/agentUniversity/telegram/otel/oauth 5줄 제외");
        assert!(lines.iter().any(|l| l.as_str().unwrap().starts_with("grpc: disabled")));
        assert!(!lines.iter().any(|l| l.as_str().unwrap().starts_with("calendar:")));
        assert_eq!(r["gitignore"]["managed"], true);
        assert!(r["gitignore"]["lines"].as_array().unwrap().len() > 0);
    }

    #[test]
    fn text_summary_ok_headline_when_reachable_and_model_served() {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "http://localhost:11434/v1".into();
        s.model = "gpt-4".into();
        let out = doctor_report(&s, &reachable_probe());
        let text = doctor_text_summary(&out);
        assert!(text.starts_with("doctor: ok\n"), "{text}");
        assert!(text.contains("provider: reachable (2 models)"), "{text}");
        assert!(!text.contains("model:"), "ok 상태에서는 model 줄이 없어야 한다: {text}");
    }

    #[test]
    fn text_summary_attention_headline_when_unreachable() {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "http://localhost:11434/v1".into();
        s.model = "gpt-4".into();
        let out = doctor_report(&s, &net_unreachable());
        let text = doctor_text_summary(&out);
        assert!(text.starts_with("doctor: attention - the active provider did not answer\n"), "{text}");
        assert!(text.contains("provider: unreachable - connection refused"), "{text}");
    }

    #[test]
    fn text_summary_attention_headline_when_model_not_served() {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "http://localhost:11434/v1".into();
        s.model = "claude-3".into();
        let out = doctor_report(&s, &reachable_probe());
        let text = doctor_text_summary(&out);
        assert!(
            text.starts_with("doctor: attention - the configured model \"claude-3\" is not served by this endpoint\n"),
            "{text}"
        );
        assert!(text.contains("model: \"claude-3\" is not in this endpoint's list (served: gpt-4, gpt-3.5)"), "{text}");
    }

    #[test]
    fn doctor_report_unreachable_shape() {
        let mut s = Settings::default();
        s.engine = EngineId::OpenaiCompat;
        s.base_url = "http://localhost:9999/v1".into();
        s.model = "m".into();
        let r = doctor_report(&s, &net_unreachable());
        assert_eq!(r["ok"], false);
        assert_eq!(r["serverProbe"], "unknown");
        assert_eq!(r["preSendGate"], "blocked");
        assert!(r["error"].as_str().unwrap().contains("connection refused"));
    }
}
