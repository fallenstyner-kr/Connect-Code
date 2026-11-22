// Integration status tools — 원본 `extraTools.ts` 의 calendar_*/telegram_status/otel_status/
// oauth_status 디스패치. 상태 판정·HTTP 클라이언트 정본은 crate::integrations (원본
// src/integrations/ 대응) 와 crate::p12_auth (OtelWrapper) 에 있고, 여기는 settings+secrets 를
// 받아 그 구현을 호출하는 도구 레이어다 (원본처럼 secrets 실존 확인까지).

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::integrations::SecretsLookup;

/// 도구 디스패치 컨텍스트 — 원본 런타임이 도구 구현에 주는 settings+secrets.
/// settings 는 원본 설정 JSON (Settings::raw), secrets 는 원본 ApiKeyStore 대응
/// (vscode_secret_store 파일 저장소).
pub struct ToolContext {
    pub settings: Value,
    pub secrets: Option<Box<SecretsLookup>>,
}

/// calendar_status — 원본 `calendarStatus(settings, secrets)`.
pub fn calendar_status_tool(input: &Value, ctx: &ToolContext) -> Value {
    crate::integrations::calendar_status(&ctx.settings, ctx.secrets.as_deref())
}

/// calendar_list_events — 원본 `GoogleCalendarClient.listEvents` (실제 GET).
/// 원본 디스패치: 비활성 → disabled, 토큰 없음 → missing_auth, 그 외 fetch → 정규화.
pub fn calendar_list_events_tool(input: &Value, ctx: &ToolContext) -> Value {
    let fetcher = std::boxed::Box::new(crate::integrations::DefaultIntegrationFetcher::new(false))
        as crate::integrations::IntegrationFetcher;
    crate::integrations::calendar_list_events(
        &ctx.settings,
        ctx.secrets.as_deref(),
        input,
        &fetcher,
    )
}

/// telegram_status — 원본 `telegramStatus(settings, secrets)` (토큰 실존 시 missing_token 승격).
pub fn telegram_status_tool(input: &Value, ctx: &ToolContext) -> Value {
    crate::integrations::telegram_status(&ctx.settings, ctx.secrets.as_deref())
}

/// otel_status — 원본 `otelStatus(settings)` (OtelWrapper, p12_auth).
pub fn otel_status_tool(input: &Value, ctx: &ToolContext) -> Value {
    let status = crate::p12_auth::otel_status(&ctx.settings);
    json!({ "enabled": status.enabled, "state": status.state, "message": status.message })
}

/// oauth_status — 원본 디스패치: `oauthStatus(settings, secrets)` 이고
/// `ok = state == "configured" || state == "refresh_required"`.
pub fn oauth_status_tool(input: &Value, ctx: &ToolContext) -> Value {
    crate::p12_auth::oauth_status_with_secrets(&ctx.settings, ctx.secrets.as_deref())
}

/// 원본 `resolveFirecrawlApiKey` — ref 는 settings.optional.firecrawl.apiKeyRef ?? 상수.
pub fn resolve_firecrawl_api_key(
    settings: &Value,
    secrets: Option<&SecretsLookup>,
) -> (String, Option<String>) {
    let ref_ = crate::integrations::firecrawl_key_ref(settings);
    let value = secrets.and_then(|s| s(&ref_));
    (ref_, value)
}

/// Register all integration status tools — 원본 `EXTRA_TOOL_SPECS` 디스패치.
pub fn register_integration_tools(
    tools: &mut HashMap<String, Box<dyn Fn(&Value, &ToolContext) -> Value>>,
) {
    tools.insert("calendar_status".to_string(), Box::new(calendar_status_tool));
    tools.insert("calendar_list_events".to_string(), Box::new(calendar_list_events_tool));
    tools.insert("telegram_status".to_string(), Box::new(telegram_status_tool));
    tools.insert("otel_status".to_string(), Box::new(otel_status_tool));
    tools.insert("oauth_status".to_string(), Box::new(oauth_status_tool));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(settings: Value, secrets: Option<Box<SecretsLookup>>) -> ToolContext {
        ToolContext { settings, secrets }
    }

    #[test]
    fn calendar_status_disabled() {
        let result = calendar_status_tool(&json!({}), &ctx(json!({}), None));
        assert_eq!(result["state"], "disabled");
        assert_eq!(result["provider"], "google-calendar");
    }

    /// 원본 규칙: 동기 판정은 secrets 가 있어도 실존 확인까지 — 있어야 configured.
    #[test]
    fn calendar_status_with_secrets() {
        let settings = json!({ "integrations": { "calendar": { "enabled": true } } });
        let s = crate::integrations::calendar_status(&settings, None);
        assert_eq!(s["state"], "missing_auth");
        assert_eq!(s["credentialRef"], "CONNECT_CODE_GOOGLE_CALENDAR_CREDENTIALS");
        assert_eq!(s["calendarId"], "primary");
        let secrets: Box<SecretsLookup> =
            Box::new(|k: &str| if k.ends_with("CREDENTIALS") { Some("tok".into()) } else { None });
        let s = crate::integrations::calendar_status(&settings, Some(&*secrets));
        assert_eq!(s["state"], "configured");
        assert!(s["message"].as_str().unwrap().contains("configured for calendar \"primary\""), "{s}");
    }

    #[test]
    fn calendar_list_events_disabled() {
        let result = calendar_list_events_tool(&json!({}), &ctx(json!({}), None));
        assert_eq!(result["state"], "disabled");
        assert_eq!(result["events"], json!([]));
    }

    #[test]
    fn telegram_status_disabled() {
        let result = telegram_status_tool(&json!({}), &ctx(json!({}), None));
        assert_eq!(result["state"], "disabled");
    }

    /// 원본 상태머신: disabled → invalid_profile → missing_chat_ids → configured → (+secrets) missing_token.
    #[test]
    fn telegram_status_machine() {
        let profiles = json!([ { "id": "p1" } ]);
        // invalid_profile — 켜짐, 프로필 없음.
        let s = json!({ "activeProfileId": "p1", "profiles": [ { "id": "other" } ], "optional": { "telegram": { "enabled": true, "allowedChatIds": ["123"] } } });
        assert_eq!(telegram_status_tool(&json!({}), &ctx(s, None))["state"], "invalid_profile");
        // missing_chat_ids.
        let s = json!({ "activeProfileId": "p1", "profiles": profiles, "optional": { "telegram": { "enabled": true, "allowedChatIds": [] } } });
        assert_eq!(telegram_status_tool(&json!({}), &ctx(s.clone(), None))["state"], "missing_chat_ids");
        // configured (동기) → secrets 에 토큰 없으면 missing_token 승격.
        let s = json!({ "activeProfileId": "p1", "profiles": profiles, "optional": { "telegram": { "enabled": true, "allowedChatIds": [" 123 ", "+456"] } } });
        assert_eq!(telegram_status_tool(&json!({}), &ctx(s.clone(), None))["state"], "configured");
        // trim + 선행 + 제거 정규화.
        assert_eq!(
            telegram_status_tool(&json!({}), &ctx(s.clone(), None))["allowedChatIds"],
            json!(["123", "456"])
        );
        let secrets: Box<SecretsLookup> = Box::new(|_| None);
        assert_eq!(telegram_status_tool(&json!({}), &ctx(s.clone(), Some(secrets)))["state"], "missing_token");
        let secrets: Box<SecretsLookup> = Box::new(|k: &str| {
            if k == "CONNECT_CODE_TELEGRAM_BOT_TOKEN" { Some("t".into()) } else { None }
        });
        assert_eq!(telegram_status_tool(&json!({}), &ctx(s.clone(), Some(secrets)))["state"], "configured");
        // is_telegram_chat_allowed — 문자열 일치 또는 숫자 일치.
        assert!(crate::integrations::is_telegram_chat_allowed(&s, "+123"));
        assert!(crate::integrations::is_telegram_chat_allowed(&s, "456"));
        assert!(!crate::integrations::is_telegram_chat_allowed(&s, "999"));
        assert_eq!(
            crate::integrations::telegram_status_text(&telegram_status_tool(&json!({}), &ctx(s.clone(), None))),
            "telegram: configured - Telegram bot is enabled for profile p1; token secret is checked by /doctor or /telegram status."
        );
    }

    #[test]
    fn otel_status_disabled() {
        let result = otel_status_tool(&json!({}), &ctx(json!({}), None));
        assert_eq!(result["state"], "disabled");
    }

    #[test]
    fn oauth_status_not_configured() {
        let result = oauth_status_tool(&json!({}), &ctx(json!({}), None));
        assert_eq!(result["state"], "disabled");
    }

    /// 원본 OAuthStatus 규칙: invalid_profile → unsupported_profile → refresh_failed →
    /// configured → (+secrets) missing_access_token → 만료 시 missing_refresh_token/refresh_required.
    #[test]
    fn oauth_status_machine() {
        let on = |extra: Value| json!({
            "activeProfileId": "p1",
            "profiles": [ { "id": "p1", "engine": "anthropic" }, { "id": "p2", "engine": "openai" } ],
            "optional": { "oauth": extra }
        });
        assert_eq!(oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": false })), None))["state"], "disabled");
        assert_eq!(oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true, "profileId": "nope" })), None))["state"], "invalid_profile");
        assert_eq!(
            oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true, "profileId": "p2" })), None))["state"],
            "unsupported_profile"
        );
        assert_eq!(
            oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true, "lastRefreshError": "token sk-abcdefgh12345678 down" })), None))["state"],
            "refresh_failed"
        );
        // 원본 redactSecretText — sk- 토큰 마스킹.
        let m = oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true, "lastRefreshError": "token sk-abcdefgh12345678 down" })), None))
            ["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(m.contains("[REDACTED]"), "{m}");
        assert!(!m.contains("sk-abcdefgh"), "마스킹 안 됨: {m}");
        // configured (secrets 없으면 config 상태까지).
        assert_eq!(oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true })), None))["state"], "configured");
        // secrets 있음 → access_token 실존 확인.
        let secrets_none: Box<SecretsLookup> = Box::new(|_| None);
        assert_eq!(
            oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true })), Some(secrets_none)))["state"],
            "missing_access_token"
        );
        // access 있고 만료 아님 → configured.
        let secrets_all: Box<SecretsLookup> = Box::new(|_| Some("tok".into()));
        assert_eq!(
            oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true })), Some(secrets_all)))["state"],
            "configured"
        );
        // 만료 + refresh 없음 → missing_refresh_token.
        let past = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            - 60)
            .to_string();
        let past_iso = crate::p12_auth::iso_ahead(-60);
        let _ = past;
        let secrets_ref_only: Box<SecretsLookup> = Box::new(|k: &str| {
            if k.ends_with("BEARER") {
                Some("tok".into())
            } else {
                None
            }
        });
        assert_eq!(
            oauth_status_tool(
                &json!({}),
                &ctx(on(json!({ "enabled": true, "expiresAt": past_iso })), Some(secrets_ref_only))
            )["state"],
            "missing_refresh_token"
        );
        // 만료 + refresh 있음 → refresh_required.
        let secrets_all2: Box<SecretsLookup> = Box::new(|_| Some("tok".into()));
        assert_eq!(
            oauth_status_tool(&json!({}), &ctx(on(json!({ "enabled": true, "expiresAt": past_iso })), Some(secrets_all2)))["state"],
            "refresh_required"
        );
    }

    #[test]
    fn register_all_tools() {
        let mut tools: HashMap<String, Box<dyn Fn(&Value, &ToolContext) -> Value>> = HashMap::new();
        register_integration_tools(&mut tools);
        assert!(tools.contains_key("calendar_status"));
        assert!(tools.contains_key("calendar_list_events"));
        assert!(tools.contains_key("telegram_status"));
        assert!(tools.contains_key("otel_status"));
        assert!(tools.contains_key("oauth_status"));
    }
}