//! integrations — 원본 `src/integrations/` 의 Calendar·Telegram·Firecrawl.
//!
//! 원본 규칙대로 "상태 판정 모듈"(*Status) 과 "실제 HTTP 클라이언트"로 나뉜다.
//! 모든 외부 나감은 원본 `engine/net/SafeFetch.js` 경로 (SSRF 가드) 를 통과한다 —
//! Rust 대응은 p10_tools 의 parse/blocked 판정 + reqwest blocking (테스트는 fetcher
//! 주입, 원본도 fetchImpl 옵션).
//!
//! - CalendarStatus.ts → `calendar_config_status`/`calendar_status` (+ secrets 실존 승격)
//! - GoogleCalendarClient.ts → `calendar_list_events` (실제 GET)
//! - TelegramBotStatus.ts → `telegram_config_status`/`telegram_status` (+ missing_token 승격)
//!   · `is_telegram_chat_allowed` · `resolve_telegram_profile`
//!   (원본 TelegramBotBridge.ts 는 텔레그램 API 통신이 없다 — 런타임 디스패치 절반만이며,
//!   그 런타임은 이 빌드에서 agent.rs 이므로 브리지 디스패치는 여기 없다.)
//! - FirecrawlClient.ts → `firecrawl_search` (실제 POST)
//!
//! secrets: 원본 `ApiKeyStore` 주입점 — Rust 대응은 vscode_secret_store.rs (파일 저장소).

use serde_json::{json, Value};

// ---------------------------------------------------------------- 설정 경로 헬퍼 (원본 schema)
// 원본: integrations.calendar.{enabled,credentialRef,calendarId} /
//        optional.telegram.{enabled,tokenRef,allowedChatIds,profileId} /
//        optional.firecrawl.{enabled,apiKeyRef}

fn setting_path(settings: &Value, path: &[&str]) -> Option<Value> {
    let mut cur = settings;
    for p in path {
        cur = cur.get(*p)?;
    }
    Some(cur.clone())
}

fn path_bool(settings: &Value, path: &[&str]) -> bool {
    setting_path(settings, path).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn path_str<'a>(settings: &'a Value, path: &[&str], fallback: &str) -> String {
    setting_path(settings, path)
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| fallback.to_string())
}

/// 원본 `DEFAULT_CALENDAR_CREDENTIAL_REF` / `DEFAULT_CALENDAR_ID`.
pub const DEFAULT_CALENDAR_CREDENTIAL_REF: &str = "CONNECT_CODE_GOOGLE_CALENDAR_CREDENTIALS";
pub const DEFAULT_CALENDAR_ID: &str = "primary";
/// 원본 `DEFAULT_TELEGRAM_TOKEN_REF`.
pub const DEFAULT_TELEGRAM_TOKEN_REF: &str = "CONNECT_CODE_TELEGRAM_BOT_TOKEN";
/// 원본 `DEFAULT_FIRECRAWL_KEY_REF`.
pub const DEFAULT_FIRECRAWL_KEY_REF: &str = "CONNECT_CODE_FIRECRAWL_API_KEY";

/// 원본 `SecretStore.getApiKey` 주입점 — secrets 실존 확인용 (Rust 대응:
/// vscode_secret_store.rs 의 파일 저장소). 없으면 "실존 확인 안 함" 경로 (원본도 secrets
/// 없으면 동기 판정까지).
pub type SecretsLookup = dyn Fn(&str) -> Option<String> + Send + Sync;

pub fn calendar_credential_ref(settings: &Value) -> String {
    path_str(settings, &["integrations", "calendar", "credentialRef"], DEFAULT_CALENDAR_CREDENTIAL_REF)
}

pub fn google_calendar_id(settings: &Value) -> String {
    path_str(settings, &["integrations", "calendar", "calendarId"], DEFAULT_CALENDAR_ID)
}

/// 원본 `calendarConfigStatus` — 동기, 비밀값을 확인하지 않으므로 missing_auth 까지.
pub fn calendar_config_status(settings: &Value) -> Value {
    calendar_status_inner(settings, None)
}

/// 원본 `calendarStatus(settings, secrets)` — secrets 가 있을 때 실존 확인해 configured 까지.
pub fn calendar_status(settings: &Value, secrets: Option<&SecretsLookup>) -> Value {
    calendar_status_inner(settings, secrets)
}

fn calendar_status_inner(settings: &Value, secrets: Option<&SecretsLookup>) -> Value {
    let enabled = path_bool(settings, &["integrations", "calendar", "enabled"]);
    let credential_ref = calendar_credential_ref(settings);
    let calendar_id = google_calendar_id(settings);
    if !enabled {
        return json!({
            "enabled": false,
            "state": "disabled",
            "credentialRef": credential_ref,
            "calendarId": calendar_id,
            "provider": "google-calendar",
            "message": "Google Calendar integration is disabled."
        });
    }
    let credential = secrets.and_then(|s| s(&credential_ref));
    let state = if credential.is_some() { "configured" } else { "missing_auth" };
    let message = if state == "configured" {
        format!("Google Calendar credentials are configured for calendar \"{calendar_id}\".")
    } else {
        format!("Google Calendar is enabled but credentials are missing. Configure secret ref \"{credential_ref}\".")
    };
    json!({
        "enabled": true,
        "state": state,
        "credentialRef": credential_ref,
        "calendarId": calendar_id,
        "provider": "google-calendar",
        "message": message
    })
}

/// 원본 `resolveGoogleCalendarAccessToken` — ref 의 비밀값을 읽어 parseAccessToken 으로
/// 정규화. 순수 토큰 문자열일 수도, {access_token}/{token} JSON 블롭일 수도 있다.
pub fn resolve_google_calendar_access_token(
    settings: &Value,
    secrets: Option<&SecretsLookup>,
) -> (String, Option<String>) {
    let ref_ = calendar_credential_ref(settings);
    let raw = secrets.and_then(|s| s(&ref_));
    let raw = match raw {
        Some(r) if !r.is_empty() => r,
        _ => return (ref_, None),
    };
    (ref_, Some(parse_access_token(&raw)))
}

fn parse_access_token(raw: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
        let v = string_value(&parsed, "access_token")
            .or_else(|| string_value(&parsed, "token"));
        if let Some(v) = v {
            return v;
        }
    }
    raw.to_string()
}

/// 원본 `stringValue` — 문자열이고 trim 후 비어 있지 않을 때만 (trim 한 값).
fn string_value(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// 원본 `normalizeGoogleCalendarEvents` — {items:[...]} 를 기대, 항목마다 normalizeEvent.
/// id 없는 항목은 버리고, summary 는 "(no title)" 폴백, start/end 는 dateTime 또는 date.
pub fn normalize_google_calendar_events(value: &Value) -> Vec<Value> {
    let items = value.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let id = string_value(item, "id")?;
            let mut event = json!({
                "id": id,
                "summary": string_value(item, "summary").unwrap_or_else(|| "(no title)".into()),
            });
            for k in ["start", "end"] {
                if let Some(t) = event_time(item, k) {
                    event[k] = json!(t);
                }
            }
            if let Some(l) = string_value(item, "htmlLink") {
                event["htmlLink"] = json!(l);
            }
            Some(event)
        })
        .collect()
}

fn event_time(item: &Value, key: &str) -> Option<String> {
    let v = item.get(key)?;
    if !v.is_object() {
        return None;
    }
    string_value(v, "dateTime").or_else(|| string_value(v, "date"))
}

/// Google Calendar API v3 — 이벤트 목록 조회만 구현한 얇은 클라이언트 (원본 규칙).
/// `singleEvents=true&orderBy=startTime` 고정, maxResults 1~50 clamp(기본 10), Bearer 인증.
/// 기본 base URL 은 https://www.googleapis.com/calendar/v3 — 테스트는 로컬 서버로 주입한다.
pub fn calendar_list_events(
    settings: &Value,
    secrets: Option<&SecretsLookup>,
    input: &Value,
    fetcher: &IntegrationFetcher,
) -> Value {
    if !path_bool(settings, &["integrations", "calendar", "enabled"]) {
        return json!({ "state": "disabled", "events": [], "message": "Google Calendar integration is disabled." });
    }
    let (ref_, token) = resolve_google_calendar_access_token(settings, secrets);
    let Some(token) = token else {
        return json!({
            "state": "missing_auth",
            "events": [],
            "message": format!("Google Calendar credentials are missing. Configure secret ref \"{ref_}\".")
        });
    };
    let calendar_id = google_calendar_id(settings);
    let base = option_str(settings, &["integrations", "calendar", "baseUrl"], "https://www.googleapis.com/calendar/v3");
    let max_results = input
        .get("maxResults")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, 50);
    let mut url = format!(
        "{}/calendars/{}/events?singleEvents=true&orderBy=startTime&maxResults={}",
        base.trim_end_matches('/'),
        urlencode(&calendar_id),
        max_results
    );
    for k in ["timeMin", "timeMax"] {
        if let Some(v) = input.get(k).and_then(|v| v.as_str()) {
            url.push_str(&format!("&{k}={}", urlencode(v)));
        }
    }
    match fetcher.get(&url, Some(&format!("Bearer {token}"))) {
        Ok((status, body)) if (200..300).contains(&status) => {
            let parsed: Value = match serde_json::from_str(&body) {
                Ok(p) => p,
                Err(_) => return json!({ "state": "configured", "calendarId": calendar_id, "events": [], "message": "Google Calendar response is not JSON." }),
            };
            json!({ "state": "configured", "calendarId": calendar_id, "events": normalize_google_calendar_events(&parsed) })
        }
        Ok((status, body)) => json!({
            "state": "configured",
            "calendarId": calendar_id,
            "events": [],
            "message": format!("Google Calendar events failed: {status} {}", body.chars().take(500).collect::<String>())
        }),
        Err(e) => json!({ "state": "configured", "calendarId": calendar_id, "events": [], "message": e }),
    }
}

/// 원본에 없는 도구 — 이 빌드가 이미 갖고 있던 stub 자리를 유지하되 실제 경로로 쓴다
/// (기록: 원본 `TelegramBotBridge.ts` 는 텔레그램 API 통신이 없고 roadmap 도 planned).
/// 실제 전송은 원본 경로 (SafeFetch POST) — 주입 fetcher 로 bot{token}/sendMessage.
pub fn telegram_send_message(
    chat_id: i64,
    text: &str,
    secrets: Option<&SecretsLookup>,
    fetcher: &IntegrationFetcher,
) -> Value {
    let token = secrets
        .and_then(|s| s(DEFAULT_TELEGRAM_TOKEN_REF))
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        return json!({ "ok": false, "message": format!("Telegram bot token is missing. Configure secret ref \"{DEFAULT_TELEGRAM_TOKEN_REF}\".") });
    };
    match fetcher.post(
        &format!("https://api.telegram.org/bot{token}/sendMessage"),
        &json!({ "chat_id": chat_id, "text": text }).to_string(),
        // B-3: 이 인자는 Authorization 값이다. 텔레그램은 토큰이 URL 에 있으므로 헤더를 보내지 않는다
        // (종전에는 "application/json" 이 Authorization 헤더로 나갔다).
        "",
    ) {
        Ok((status, body)) if (200..300).contains(&status) => json!({ "ok": true, "status": status, "response": body }),
        Ok((status, body)) => json!({
            "ok": false,
            "status": status,
            "message": format!("Telegram send failed: {status} {}", body.chars().take(500).collect::<String>())
        }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 원본 `normalizeFirecrawlResults` — .data 또는 .results 배열 모두 수용. url(link) 없는
/// 항목 버림, title 은 url 폴백, snippet 은 description → snippet → markdown.
/// 원본 `resolveFirecrawlApiKey` 의 ref 부분 — settings.optional.firecrawl.apiKeyRef ?? 상수.
pub fn firecrawl_key_ref(settings: &Value) -> String {
    path_str(settings, &["optional", "firecrawl", "apiKeyRef"], DEFAULT_FIRECRAWL_KEY_REF)
}

pub fn normalize_firecrawl_results(value: &Value, limit: usize) -> Vec<Value> {
    let raw = value
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| value.get("results").and_then(|v| v.as_array()))
        .cloned()
        .unwrap_or_default();
    raw.iter()
        .filter_map(|item| {
            let url = string_value(item, "url").or_else(|| string_value(item, "link"))?;
            let mut r = json!({ "title": string_value(item, "title").unwrap_or_else(|| url.clone()), "url": url });
            if let Some(s) = string_value(item, "description")
                .or_else(|| string_value(item, "snippet"))
                .or_else(|| string_value(item, "markdown"))
            {
                r["snippet"] = json!(s);
            }
            Some(r)
        })
        .take(limit.max(0))
        .collect()
}

/// Firecrawl 웹 검색 (원본 `FirecrawlClient.search`) — {query, limit} JSON POST, Bearer 인증.
pub fn firecrawl_search(
    settings: &Value,
    secrets: Option<&SecretsLookup>,
    query: &str,
    limit: usize,
    fetcher: &IntegrationFetcher,
) -> Value {
    let provider = "firecrawl";
    if !path_bool(settings, &["optional", "firecrawl", "enabled"]) {
        return json!({
            "provider": provider, "query": query, "status": "firecrawl_disabled", "degraded": true,
            "maxResults": limit, "results": [],
            "message": "Firecrawl web search is selected, but optional.firecrawl.enabled is false."
        });
    }
    let ref_ = path_str(settings, &["optional", "firecrawl", "apiKeyRef"], DEFAULT_FIRECRAWL_KEY_REF);
    let api_key = secrets.and_then(|s| s(&ref_));
    let Some(api_key) = api_key.filter(|k| !k.is_empty()) else {
        return json!({
            "provider": provider, "query": query, "status": "firecrawl_missing_key", "degraded": true,
            "maxResults": limit, "results": [],
            "message": format!("Firecrawl web search requires an API key. Configure secret ref \"{ref_}\".")
        });
    };
    let api_url = option_str(settings, &["optional", "firecrawl", "apiUrl"], "https://api.firecrawl.dev/v1/search");
    let body = json!({ "query": query, "limit": limit }).to_string();
    match fetcher.post(&api_url, &body, &format!("Bearer {api_key}")) {
        Ok((status, text)) if (200..300).contains(&status) => {
            let parsed: Value = match serde_json::from_str(&text) {
                Ok(p) => p,
                Err(_) => return json!({ "provider": provider, "query": query, "status": "firecrawl_configured", "degraded": true, "maxResults": limit, "results": [], "message": "Firecrawl response is not JSON." }),
            };
            let results = normalize_firecrawl_results(&parsed, limit);
            json!({
                "provider": provider, "query": query, "status": "firecrawl_configured", "degraded": false,
                "maxResults": limit, "results": results,
                "message": format!("Firecrawl returned {} result(s).", results.len())
            })
        }
        Ok((status, text)) => json!({
            "provider": provider, "query": query, "status": "firecrawl_configured", "degraded": true,
            "maxResults": limit, "results": [],
            "message": format!("Firecrawl search failed: {status} {}", text.chars().take(500).collect::<String>())
        }),
        Err(e) => json!({ "provider": provider, "query": query, "status": "firecrawl_configured", "degraded": true, "maxResults": limit, "results": [], "message": e }),
    }
}

/// 원본 `buildTelegramStatus` — disabled → invalid_profile → missing_chat_ids → configured.
pub fn telegram_config_status(settings: &Value) -> Value {
    telegram_status_inner(settings, None)
}

/// 원본 `telegramStatus(settings, secrets)` — 설정 판정이 configured 면 실제로 토큰을
/// 조회해 없으면 missing_token 으로 승격.
pub fn telegram_status(settings: &Value, secrets: Option<&SecretsLookup>) -> Value {
    telegram_status_inner(settings, secrets)
}

fn telegram_status_inner(settings: &Value, secrets: Option<&SecretsLookup>) -> Value {
    let enabled = path_bool(settings, &["optional", "telegram", "enabled"]);
    let token_ref = path_str(settings, &["optional", "telegram", "tokenRef"], DEFAULT_TELEGRAM_TOKEN_REF);
    let profile_id = path_str(settings, &["optional", "telegram", "profileId"], "default");
    let allowed: Vec<String> = setting_path(settings, &["optional", "telegram", "allowedChatIds"])
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|v| match v {
            Value::String(s) => s.trim().trim_start_matches('+').to_string(),
            other => other.to_string().trim().trim_start_matches('+').to_string(),
        })
        .filter(|s| !s.is_empty())
        .collect();
    let profiles: Vec<Value> = setting_path(settings, &["profiles"])
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let base = |state: &str, message: String| {
        json!({
            "enabled": enabled,
            "state": state,
            "tokenRef": token_ref,
            "allowedChatIds": allowed,
            "profileId": profile_id,
            "message": message
        })
    };
    if !enabled {
        return base("disabled", "Telegram bot integration is disabled.".into());
    }
    // 원본은 settings.profiles 에서 프로필을 조회한다 (profileId 기본 = activeProfileId).
    let active = setting_path(settings, &["activeProfileId"])
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "default".into());
    let profile_id = if setting_path(settings, &["optional", "telegram", "profileId"]).is_some() {
        profile_id.clone()
    } else {
        active.clone()
    };
    let base = |state: &str, message: String| {
        json!({
            "enabled": enabled,
            "state": state,
            "tokenRef": token_ref,
            "allowedChatIds": allowed,
            "profileId": profile_id,
            "message": message
        })
    };
    if !profiles.iter().any(|p| p.get("id").and_then(|v| v.as_str()) == Some(profile_id.as_str())) {
        return base("invalid_profile", format!("Telegram profile {profile_id} is not configured."));
    }
    if allowed.is_empty() {
        return base("missing_chat_ids", "Telegram bot requires at least one allowed chat ID.".into());
    }
    if let Some(secrets) = secrets {
        if secrets(&token_ref).filter(|t| !t.is_empty()).is_none() {
            return base(
                "missing_token",
                format!("Telegram bot token is missing from secret ref {token_ref}."),
            );
        }
        return base(
            "configured",
            format!("Telegram bot is configured for profile {profile_id} with {} allowed chat ID(s).", allowed.len()),
        );
    }
    base(
        "configured",
        format!("Telegram bot is enabled for profile {profile_id}; token secret is checked by /doctor or /telegram status."),
    )
}

/// 원본 `isTelegramChatAllowed` — 후보/허용 목록 모두 trim+선행 + 제거, 문자열 일치 또는 숫자 일치.
pub fn is_telegram_chat_allowed(settings: &Value, chat_id: &str) -> bool {
    let normalize = |v: &str| v.trim().trim_start_matches('+').to_string();
    let normalized = normalize(chat_id);
    let numeric: Option<f64> = normalized.parse().ok();
    setting_path(settings, &["optional", "telegram", "allowedChatIds"])
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|v| match v {
            Value::String(s) => normalize(s),
            other => normalize(&other.to_string()),
        })
        .any(|allowed| allowed == normalized || numeric.map(|n| allowed.parse::<f64>() == Ok(n)).unwrap_or(false))
}

/// 원본 `telegramStatusText`.
pub fn telegram_status_text(status: &Value) -> String {
    format!(
        "telegram: {} - {}",
        status["state"].as_str().unwrap_or(""),
        status["message"].as_str().unwrap_or("")
    )
}

fn option_str(settings: &Value, path: &[&str], default: &str) -> String {
    setting_path(settings, path)
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| default.to_string())
}

/// application/x-www-form-urlencoded 스타일 percent-encoding (URL path·query 용).
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 원본 `SafeFetch` 경로 — 설정된 대상만 나간다 (SSRF: 프라이빗·링크로컬·메타데이터 블록,
/// loopback 은 allowLoopback 옵션일 때만 통과). 테스트는 fetcher 주입으로 결정적 검증
/// (원본도 fetchImpl 옵션). 기본값은 reqwest blocking + allowLoopback (로컬 테스트 서버).
pub type IntegrationFetcher =
    std::boxed::Box<dyn IntegrationFetcherTrait + Send + Sync>;

pub trait IntegrationFetcherTrait {
    fn get(&self, url: &str, bearer: Option<&str>) -> Result<(u16, String), String>;
    fn post(&self, url: &str, body: &str, bearer: &str) -> Result<(u16, String), String>;
}

pub struct DefaultIntegrationFetcher {
    allow_loopback: bool,
}

impl DefaultIntegrationFetcher {
    /// 원본 SafeFetch 기본은 loopback 차단. 테스트가 로컬 서버를 쓰도록 여는 플래그
    /// (원본 `allowLoopback` — "여는 곳은 대상이 로컬인 것이 정상이라고 호출자가 말할 때만").
    pub fn new(allow_loopback: bool) -> Self {
        DefaultIntegrationFetcher { allow_loopback }
    }
}

impl DefaultIntegrationFetcher {
    fn guard(&self, url: &str) -> Result<(), String> {
        let parsed = crate::p10_tools::parse_safe_fetch_url(url)
            .map_err(|e| format!("Failed to parse URL '{url}': {e}"))?;
        let blocked = crate::p10_tools::is_blocked_network_address(&parsed.host);
        if blocked && !(self.allow_loopback && crate::p10_tools::is_loopback_address(&parsed.host)) {
            return Err(format!("blocked target {}", parsed.host));
        }
        Ok(())
    }
}

impl IntegrationFetcherTrait for DefaultIntegrationFetcher {
    fn get(&self, url: &str, bearer: Option<&str>) -> Result<(u16, String), String> {
        self.guard(url)?;
        self.send(url, "GET", None, bearer)
    }

    fn post(&self, url: &str, body: &str, bearer: &str) -> Result<(u16, String), String> {
        self.guard(url)?;
        self.send(url, "POST", Some(body), Some(bearer))
    }
}

/// 통합 API 응답 본문 상한.
const MAX_INTEGRATION_BYTES: u64 = 4 * 1024 * 1024;

impl DefaultIntegrationFetcher {
    /// URL 의 호스트를 풀어 모든 주소가 허용 대상인지 확인한다(`allow_loopback` 이면 loopback 만 예외).
    fn resolve_checked(&self, url: &str) -> Result<(String, Vec<std::net::SocketAddr>), String> {
        use std::net::ToSocketAddrs;
        let parsed = crate::p10_tools::parse_safe_fetch_url(url).map_err(|e| format!("Failed to parse URL '{url}': {e}"))?;
        let port = parsed.port.unwrap_or(if parsed.scheme == "https" { 443 } else { 80 });
        let resolved: Vec<std::net::SocketAddr> = (parsed.host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| format!("DNS resolution failed for '{}': {e}", parsed.host))?
            .collect();
        if resolved.is_empty() {
            return Err(format!("DNS resolution returned no addresses for '{}'", parsed.host));
        }
        for sock in &resolved {
            if crate::p10_tools::is_blocked_ip(sock.ip()) && !(self.allow_loopback && sock.ip().is_loopback()) {
                return Err(format!("blocked target {} resolved to {}", parsed.host, sock.ip()));
            }
        }
        Ok((parsed.host, resolved))
    }

    fn send(
        &self,
        url: &str,
        method: &str,
        body: Option<&str>,
        bearer: Option<&str>,
    ) -> Result<(u16, String), String> {
        // V-06: 이름이 사설 주소로 풀리는 도메인(DNS 재바인딩 포함)을 막으려 풀린 주소를 검증하고 그 주소로 고정한다.
        let (host, resolved) = self.resolve_checked(url)?;
        // Tokio 런타임 스레드에서 호출되어도 reqwest::blocking::Client 생성/해제 패닉이 나지 않게 격리 OS 스레드 사용.
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut builder = reqwest::blocking::Client::builder()
                    .connect_timeout(std::time::Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .resolve_to_addrs(&host, &resolved);
                // Y-12: 끝 점이 붙은 이름(`https://rebind.example./`)은 요청 URL 의 호스트에 점이 남아 위 고정과 짝이 맞지 않는다 —
                // 그 이름도 같은 주소로 고정해 시스템 DNS 재조회(재바인딩)를 막는다(`mcp.rs::new_pinned` 와 같은 처리).
                if let Some(url_host) = reqwest::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(|s| s.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase()))
                {
                    if url_host != host && url_host.parse::<std::net::IpAddr>().is_err() {
                        builder = builder.resolve_to_addrs(&url_host, &resolved);
                    }
                }
                let client = builder.build().map_err(|e| format!("HTTP client error: {e}"))?;
                let mut req = client
                    .request(
                        reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?,
                        url,
                    )
                    .timeout(std::time::Duration::from_secs(30))
                    .header("accept", "application/json");
                if let Some(b) = bearer.filter(|b| !b.is_empty()) {
                    req = req.header("authorization", b);
                }
                if let Some(b) = body {
                    req = req.header("content-type", "application/json").body(b.to_string());
                }
                let resp = req.send().map_err(|e| {
                    if e.is_timeout() {
                        "fetch failed: timed out".to_string()
                    } else {
                        format!("fetch failed: {e}")
                    }
                })?;
                let status = resp.status().as_u16();
                // V-06: 응답 본문은 4 MiB 까지만 읽는다.
                use std::io::Read;
                let mut buf = Vec::new();
                resp.take(MAX_INTEGRATION_BYTES + 1)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("HTTP read failed: {e}"))?;
                if buf.len() as u64 > MAX_INTEGRATION_BYTES {
                    return Err(format!("Response exceeded {MAX_INTEGRATION_BYTES} byte limit"));
                }
                Ok((status, String::from_utf8_lossy(&buf).into_owned()))
            })
            .join()
            .unwrap_or_else(|_| Err("integration fetch worker thread panicked".to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 테스트 fetcher — 로컬 테스트 서버로 주입 (원본 fetchImpl 옵션과 같은 자리).
    /// last_url/last_auth 에 본 요청을 남긴다.
    struct TestFetcher {
        base: String,
        seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>,
    }

    impl IntegrationFetcherTrait for TestFetcher {
        fn get(&self, url: &str, bearer: Option<&str>) -> Result<(u16, String), String> {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).push((url.to_string(), bearer.map(String::from)));
            Ok((
                200,
                format!(
                    "{{\"items\":[{{\"id\":\"e1\",\"summary\":\"Standup\",\"start\":{{\"dateTime\":\"2026-01-01T09:00:00Z\"}},\"htmlLink\":\"{base}\"}}],\"data\":[{{\"url\":\"https://x.example/a\",\"description\":\"d\"}}]}}",
                    base = self.base
                ),
            ))
        }
        fn post(&self, url: &str, _body: &str, bearer: &str) -> Result<(u16, String), String> {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).push((url.to_string(), Some(bearer.to_string())));
            Ok((200, r#"{"data":[{"url":"https://x.example/a","title":"T","description":"d"}]}"#.to_string()))
        }
    }

    /// V-06: 이름이 loopback 으로 풀리는 호스트는 `allow_loopback` 가 꺼져 있으면 연결하기 전에 막힌다.
    #[test]
    fn a_name_that_resolves_to_loopback_is_blocked_before_connecting() {
        let strict = DefaultIntegrationFetcher::new(false);
        let err = strict.resolve_checked("http://localhost:9/x").unwrap_err();
        assert!(err.contains("blocked target"), "{err}");
        let lax = DefaultIntegrationFetcher::new(true);
        assert!(lax.resolve_checked("http://localhost:9/x").is_ok());
    }

    /// V-06: 응답이 상한(4 MiB)을 넘으면 오류다.
    #[test]
    fn an_oversized_response_is_refused() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let body = vec![b'x'; (MAX_INTEGRATION_BYTES as usize) + 10];
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len()).as_bytes());
                let _ = s.write_all(&body);
            }
        });
        let fetcher = DefaultIntegrationFetcher::new(true);
        let err = fetcher.get(&format!("http://127.0.0.1:{port}/"), None).unwrap_err();
        assert!(err.contains("exceeded"), "{err}");
    }

    /// B-3: 텔레그램은 토큰이 URL 에 있다 — Authorization 헤더 값은 비어 있어야 한다(종전: "application/json").
    #[test]
    fn telegram_send_sends_no_authorization_value() {
        let secrets: Box<SecretsLookup> = Box::new(|_k: &str| Some("123:abc".to_string()));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fetcher = Box::new(TestFetcher { base: String::new(), seen: seen.clone() }) as IntegrationFetcher;
        let r = telegram_send_message(1, "hi", Some(&*secrets), &fetcher);
        assert_eq!(r["ok"], true);
        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(seen[0].1.as_deref(), Some(""));
    }

    #[test]
    fn calendar_list_events_actually_calls_api() {
        let settings = json!({
            "integrations": { "calendar": { "enabled": true, "baseUrl": "http://127.0.0.1:1" } }
        });
        let secrets: Box<SecretsLookup> = Box::new(|k: &str| {
            if k.ends_with("CREDENTIALS") {
                Some("{\"access_token\":\"tok\"}".into())
            } else {
                None
            }
        });
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fetcher = Box::new(TestFetcher {
            base: "http://127.0.0.1:1".into(),
            seen: seen.clone(),
        }) as IntegrationFetcher;
        let r = calendar_list_events(&settings, Some(&*secrets), &json!({ "maxResults": 3 }), &fetcher);
        assert_eq!(r["state"], "configured");
        assert_eq!(r["calendarId"], "primary");
        // 원본 normalizeEvent: id+summary+start(dateTime)+htmlLink.
        assert_eq!(r["events"][0]["id"], "e1");
        assert_eq!(r["events"][0]["summary"], "Standup");
        assert_eq!(r["events"][0]["start"], "2026-01-01T09:00:00Z");
        // 요청 URL 은 원본 규칙: singleEvents=true&orderBy=startTime&maxResults(clamp 1~50).
        // (guard 를 즉시 버려야 아래 두 번째 lock 이 산다 — std Mutex 는 비재진입.)
        let (url, auth) = seen.lock().unwrap_or_else(|e| e.into_inner())[0].clone();
        assert!(url.contains("/calendars/primary/events?singleEvents=true&orderBy=startTime&maxResults=3"), "{url}");
        assert_eq!(auth.as_deref(), Some("Bearer tok"));
        // secrets 없으면 (원본 규칙대로) fetch 하지 않고 missing_auth.
        let r = calendar_list_events(&settings, None, &json!({}), &fetcher);
        assert_eq!(r["state"], "missing_auth");
        assert_eq!(seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 1, "fetch 하면 안 됨");
    }

    /// G-25 — 기본 fetcher 는 실제 HTTP 다 (원본 SafeFetch 경로). 결정적으로:
    /// 127.0.0.1:1 — 연결 실패가 기대값 (실제 요청을 낸다는 증거). allow_loopback
    /// 플래그는 원본 규칙대로 호출자가 로컬 대상임을 말할 때만 연다.
    #[test]
    fn default_fetcher_is_real_http() {
        let f = DefaultIntegrationFetcher::new(true);
        assert!(f.get("http://127.0.0.1:1/x", Some("Bearer t")).is_err());
        assert!(f.post("http://127.0.0.1:1/x", "{}", "Bearer t").is_err());
        // 원본 기본 (loopback 차단) — 요청을 내기 전에 SSRF 로 막힌다.
        let g = DefaultIntegrationFetcher::new(false);
        let e = g.get("http://127.0.0.1:1/x", None).unwrap_err();
        assert!(e.contains("blocked"), "{e}");
    }

    /// 원본 파서 규칙: url(link) 없는 항목 버림, title url 폴백, snippet 우선순위,
    /// limit clamp, .data/.results 모두 수용.
    #[test]
    fn firecrawl_parser_rules() {
        let v = json!({
            "data": [
                { "link": "https://x.example/a", "description": "desc", "snippet": "snip", "markdown": "md" },
                { "url": "https://x.example/b", "title": "  ", "description": "  desc  " },
                { "title": "no url — dropped" },
                { "url": "https://x.example/c", "markdown": "md-only" }
            ]
        });
        let r = normalize_firecrawl_results(&v, 3);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0]["url"], "https://x.example/a");
        assert_eq!(r[0]["title"], "https://x.example/a", "title 폴백");
        assert_eq!(r[0]["snippet"], "desc", "description 우선");
        assert_eq!(r[1]["title"], "https://x.example/b");
        assert_eq!(r[1]["snippet"], "desc", "trim");
        assert_eq!(r[2]["url"], "https://x.example/c");
        assert_eq!(r[2]["snippet"], "md-only");
        // limit 0 clamp + .results 수용.
        assert_eq!(normalize_firecrawl_results(&json!({ "results": [{"url":"u"}] }), 0).len(), 0);
        assert_eq!(normalize_firecrawl_results(&json!({ "results": [{"url":"u"}] }), 5).len(), 1);
    }

    /// 원본 `parseAccessToken` — JSON 블롭이면 access_token/token, 파싱 실패·필드 없으면 원문.
    #[test]
    fn parse_access_token_rules() {
        assert_eq!(parse_access_token(r#"{"access_token":"a"}"#), "a");
        assert_eq!(parse_access_token(r#"{"token":"t"}"#), "t");
        assert_eq!(parse_access_token(r#"{"other":"x"}"#), r#"{"other":"x"}"#); // 필드 없음 → 원문
        assert_eq!(parse_access_token("raw-token"), "raw-token"); // 파싱 실패 → 원문
    }

    #[tokio::test]
    async fn default_fetcher_does_not_panic_inside_tokio_runtime() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let fetcher = DefaultIntegrationFetcher::new(true);
        let res = fetcher.get(&format!("http://127.0.0.1:{port}/test"), None);
        assert!(res.is_err());
    }
}
