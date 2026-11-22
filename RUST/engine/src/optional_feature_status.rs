//! 원본 `src/integrations/OptionalFeatureStatus.ts` — 부가 기능 상태를 한 번에 모아
//! 사람이 읽는 여러 줄 텍스트로 합성하는 조합 모듈.
//!
//! 원본 순서 그대로: grpc → otel → oauth → smartRouter(인라인) → UI 줄 3(voice/vimMode/
//! imagePaste) → telegram → calendar → agentUniversity → termux(인라인) → firecrawl.
//! 각 줄은 해당 서브시스템의 `*ConfigStatus`(전부 동기 버전 — 비밀값 조회 없이 즉시
//! 텍스트를 만들 수 있는 쪽)를 호출해 만든다. smartRouter·termux 는 전용 상태 모듈이
//! 없어 단순 불리언 체크만 인라인으로 처리한다 (원본 그대로).
//!
//! 배선: doctor 실행 경로 (`doctor.rs::doctor_report`). 원본 doctor 는 이 합성 텍스트를
//! 쓰기 전에 이미 출력한 5개(calendar·agentUniversity·telegram·otel·oauth)를 필터로
//! 걷어낸다 — 두 경로가 같은 정보를 두 번 화면에 올리지 않기 위한 것(원본 주석,
//! 2026-08-23 실측: 27줄 중 5줄 중복). 그 규칙을 그대로 둔다.

/// 원본 `DOCTOR_LINES_ALREADY_PRINTED` — doctor 가 이미 그 줄을 더 풍부한 형태로
/// 출력했으므로 합성 텍스트에서는 뺀다 (키 기준으로).
pub const DOCTOR_LINES_ALREADY_PRINTED: [&str; 5] = ["calendar", "agentUniversity", "telegram", "otel", "oauth"];

/// 원본 `optionalFeatureStatus(settings)` — 줄바꿈으로 결합한 한 덩어리 텍스트.
pub fn optional_feature_status(settings: &Value) -> String {
    optional_feature_lines(settings).join("\n")
}

/// 원본 합성 순서 그대로 (UI 줄 3개가 스플라이스되는 자리 포함).
pub fn optional_feature_lines(settings: &Value) -> Vec<String> {
    let mut lines = vec![
        grpc_line(settings),
        otel_line(settings),
        oauth_line(settings),
        // 원본 인라인: 전용 상태 모듈이 없는 두 항목.
        smart_router_line(settings),
    ];
    lines.extend(optional_ui_feature_lines(settings));
    lines.extend([
        telegram_line(settings),
        calendar_line(settings),
        agent_university_line(settings),
        format!("termux: {}", if opt_bool(settings, "termux") { "enabled" } else { "disabled" }),
        firecrawl_line(settings),
    ]);
    lines
}

/// 원본 `optionalUiFeatureStatusLines` — voice/vimMode/imagePaste 3줄.
pub fn optional_ui_feature_lines(settings: &Value) -> Vec<String> {
    // 원본 `formatLine` — 켜진 항목의 상태·문구가 여기에 박혀 있다.
    let format = |id: &str, enabled: bool, state: &str, message: &str| {
        if !enabled {
            return format!("{id}: disabled - Text chat continues normally.");
        }
        format!("{id}: {state} - {message}")
    };
    vec![
        format("voice", opt_bool(settings, "voice"), "ui_only", "Voice input must be transcribed by the host UI and reaches the shared runtime as plain text."),
        format("vimMode", opt_bool(settings, "vimMode"), "input_only", "Vim mode affects editor/input handling only; runtime messages remain plain text."),
        format("imagePaste", opt_bool(settings, "imagePaste"), "enabled", "Pasted images are saved in the app's data folder (not the workspace) as connect-data:attachments/…, sent to the provider as image content blocks when the active profile allows it (visionInput), and always named by path in the prompt so the model can re-read them with read_media_file."),
    ]
}

fn grpc_line(settings: &Value) -> String {
    let status = crate::grpc_server::grpc_status(settings);
    match status.state {
        "disabled" => "grpc: disabled".into(),
        "missing_dependency" => format!("grpc: enabled (missing optional dependency {})", status.dependency["name"].as_str().unwrap_or("")),
        _ => format!("grpc: {} ({}:{})", status.state, status.host, status.port),
    }
}

fn otel_line(settings: &Value) -> String {
    let status = crate::p12_auth::otel_status(settings);
    // 원본은 state 를 문자열로 받는다 — 이 빌드의 enum 은 serde rename 으로 같은 이름이
    // 나오므로 그 경로로 비교한다.
    match serde_json::to_value(&status.state).unwrap_or(Value::Null).as_str().unwrap_or("") {
        "disabled" => "otel: disabled".into(),
        "missing_endpoint" => "otel: enabled (missing endpoint)".into(),
        _ => "otel: enabled (endpoint configured)".into(),
    }
}

fn oauth_line(settings: &Value) -> String {
    let status = crate::p12_auth::oauth_config_status(settings);
    match status["state"].as_str().unwrap_or("") {
        "disabled" => "oauth: disabled".into(),
        "unsupported_profile" => format!("oauth: enabled (unsupported profile {})", status["profileId"].as_str().unwrap_or("")),
        "invalid_profile" => format!("oauth: enabled (invalid profile {})", status["profileId"].as_str().unwrap_or("")),
        "refresh_failed" => "oauth: enabled (refresh failed)".into(),
        _ => format!("oauth: enabled (access token ref: {}, profile: {})", status["accessTokenRef"].as_str().unwrap_or(""), status["profileId"].as_str().unwrap_or("")),
    }
}

fn smart_router_line(settings: &Value) -> String {
    let sr = settings.get("smartRouter").cloned().unwrap_or(serde_json::Value::Null);
    let enabled = sr.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    if !enabled {
        return "smartRouter: disabled".into();
    }
    let n = sr.get("candidateProfileIds").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    format!("smartRouter: enabled ({n} candidates)")
}

fn telegram_line(settings: &Value) -> String {
    let status = crate::integrations::telegram_config_status(settings);
    match status["state"].as_str().unwrap_or("") {
        "disabled" => "telegram: disabled".into(),
        "missing_chat_ids" => "telegram: enabled (missing chat IDs)".into(),
        "invalid_profile" => format!("telegram: enabled (invalid profile {})", status["profileId"].as_str().unwrap_or("")),
        _ => format!("telegram: enabled (token ref: {}, chats: {}, profile: {})", status["tokenRef"].as_str().unwrap_or(""), status["allowedChatIds"].as_array().map(|a| a.len()).unwrap_or(0), status["profileId"].as_str().unwrap_or("")),
    }
}

fn calendar_line(settings: &Value) -> String {
    let status = crate::integrations::calendar_config_status(settings);
    if status["state"].as_str() == Some("disabled") {
        return "calendar: disabled".into();
    }
    format!("calendar: enabled (credential ref: {}, calendar: {})", status["credentialRef"].as_str().unwrap_or(""), status["calendarId"].as_str().unwrap_or(""))
}

/// 원본 `agentUniversityConfigStatus` — 동기 판정 3종 (probe 는 이 합성 텍스트가 쓰지 않는다).
pub fn agent_university_config_status(settings: &Value) -> Value {
    let au = settings.get("optional").and_then(|o| o.get("agentUniversity"));
    let enabled = au.and_then(|a| a.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(false);
    if !enabled {
        return json!({ "state": "disabled" });
    }
    let endpoint = au.and_then(|a| a.get("endpoint")).and_then(|v| v.as_str());
    match endpoint {
        None => json!({ "state": "missing_endpoint" }),
        Some(e) => json!({ "state": "configured", "endpoint": e }),
    }
}

fn agent_university_line(settings: &Value) -> String {
    let status = agent_university_config_status(settings);
    match status["state"].as_str().unwrap_or("") {
        "disabled" => "agentUniversity: disabled".into(),
        "missing_endpoint" => "agentUniversity: enabled (missing endpoint)".into(),
        _ => format!("agentUniversity: enabled ({})", status["endpoint"].as_str().unwrap_or("")),
    }
}

fn firecrawl_line(settings: &Value) -> String {
    let fc = settings.get("optional").and_then(|o| o.get("firecrawl"));
    if !fc.and_then(|f| f.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(false) {
        return "firecrawl: disabled".into();
    }
    match fc.and_then(|f| f.get("apiKeyRef")).and_then(|v| v.as_str()) {
        Some(r) => format!("firecrawl: enabled (api key ref: {r})"),
        None => "firecrawl: enabled (missing api key ref)".into(),
    }
}

fn opt_bool(settings: &Value, key: &str) -> bool {
    settings
        .get("optional")
        .and_then(|o| o.get(key))
        .and_then(|v| v.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

use serde_json::{json, Value};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_disabled_is_the_full_line_set_in_order() {
        let lines = optional_feature_lines(&json!({}));
        assert_eq!(
            lines,
            vec![
                "grpc: disabled",
                "otel: disabled",
                "oauth: disabled",
                "smartRouter: disabled",
                "voice: disabled - Text chat continues normally.",
                "vimMode: disabled - Text chat continues normally.",
                "imagePaste: disabled - Text chat continues normally.",
                "telegram: disabled",
                "calendar: disabled",
                "agentUniversity: disabled",
                "termux: disabled",
                "firecrawl: disabled",
            ]
        );
        assert_eq!(optional_feature_status(&json!({})).split('\n').count(), 12);
    }

    #[test]
    fn enabled_lines_follow_original_templates() {
        let s = json!({
            "optional": {
                "grpc": { "enabled": true },
                "otel": { "enabled": true, "endpoint": "http://127.0.0.1:4318" },
                "agentUniversity": { "enabled": true, "endpoint": "http://127.0.0.1:9999" },
                "termux": { "enabled": true },
                "firecrawl": { "enabled": true, "apiKeyRef": "CONNECT_CODE_FIRECRAWL_API_KEY" },
                "imagePaste": { "enabled": true }
            },
            "smartRouter": { "enabled": true, "candidateProfileIds": ["a", "b"] }
        });
        let lines = optional_feature_lines(&s);
        // 의존성 없는 빌드의 grpc 답 (원본 messageFor → missing_dependency).
        assert_eq!(lines[0], "grpc: enabled (missing optional dependency @grpc/grpc-js)");
        assert_eq!(lines[1], "otel: enabled (endpoint configured)");
        assert_eq!(lines[3], "smartRouter: enabled (2 candidates)");
        assert_eq!(lines[6], "imagePaste: enabled - Pasted images are saved in the app's data folder (not the workspace) as connect-data:attachments/…, sent to the provider as image content blocks when the active profile allows it (visionInput), and always named by path in the prompt so the model can re-read them with read_media_file.");
        assert_eq!(lines[10], "termux: enabled");
        assert_eq!(lines[11], "firecrawl: enabled (api key ref: CONNECT_CODE_FIRECRAWL_API_KEY)");
        assert_eq!(lines[9], "agentUniversity: enabled (http://127.0.0.1:9999)");
    }

    #[test]
    fn doctor_filter_rule_is_the_original_set() {
        // 원본 doctor 는 이 5개 키를 이미 따로 출력하므로 합성 텍스트에서 걷어낸다.
        assert_eq!(DOCTOR_LINES_ALREADY_PRINTED.len(), 5);
        let s = json!({ "optional": { "grpc": { "enabled": true } } });
        let all = optional_feature_lines(&s);
        let kept: Vec<&String> = all
            .iter()
            .filter(|l| !DOCTOR_LINES_ALREADY_PRINTED.contains(&l.split(':').next().unwrap_or("")))
            .collect();
        // 12줄 중 calendar/agentUniversity/telegram/otel/oauth 5줄이 걸러진다 (grpc·smartRouter·UI3·termux·firecrawl = 7).
        assert_eq!(kept.len(), 7);
        assert!(kept.iter().any(|l| l.starts_with("grpc:")));
        assert!(!kept.iter().any(|l| l.starts_with("calendar:")));
    }

    #[test]
    fn agent_university_states() {
        assert_eq!(agent_university_config_status(&json!({}))["state"], "disabled");
        let s = agent_university_config_status(&json!({"optional":{"agentUniversity":{"enabled":true}}}));
        assert_eq!(s["state"], json!("missing_endpoint"));
    }
}
