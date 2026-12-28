//! C3·C13 — 원본 `src/providers/visionInput`/`src/auth`/`src/engine/plugins`/`src/telemetry` 의 미구현 핵심.
//!
//! - **visionInput** (C3) — 이미지 블록 송신 판정(auto/on/off + 원격 endpoint 동의).
//! - **OAuth TokenStore** (C13) — 토큰 세트 + 파일 저장소(0600).
//! - **PluginLoader** (C13) — 플러그인 매니페스트 로드 + 도구 이름 충돌 감지.
//! - **telemetry span** (C13) — 시작/종료 + 소요 시간(순수 측정).
//!
//! 원본의 OAuth 브라우저 흐름·네트워크·외부 프로세스는 재구현하지 않는다 — 순수·결정적 핵심만.
//! 기존 `plugin::PluginManifest`·`parse_manifest` 재사용.

use serde_json::{json, Value};
use std::path::Path;

// ================================================================ visionInput (C3)

/// 비전 입력 모드 — 원본 `VisionInputMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VisionInputMode {
    Auto,
    On,
    Off,
}

/// 비전 결정 — 원본 `VisionDecision`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "send")]
pub enum VisionDecision {
    #[serde(rename = "true")]
    Send,
    #[serde(rename = "false")]
    NoSend { reason: &'static str },
}

/// 값 정규화 — 원본 `normalizeVisionInput`.
pub fn normalize_vision_input(value: &Value) -> Option<VisionInputMode> {
    match value.as_str() {
        Some("auto") => Some(VisionInputMode::Auto),
        Some("on") => Some(VisionInputMode::On),
        Some("off") => Some(VisionInputMode::Off),
        _ => None,
    }
}

/// endpoint 이 이 기계 밖(원격)인가 — 원본 `isRemoteEndpoint`.
/// 비어 있으면(판단 불가) **원격**으로 읽는다.
pub fn is_remote_endpoint(base_url: &str) -> bool {
    let u = base_url.trim();
    if u.is_empty() {
        return true; // 판단 불가 → 원격.
    }
    // Y-10: 문자열 접두사 비교(`starts_with("127.")`)로는 `https://127.attacker.com` · `https://127.0.0.1@attacker.com` 이
    // 로컬로 읽혔다. 주소를 URL 로 해석해 실제 호스트가 loopback 인지 본다. scheme 없는 `localhost:8000` 은 http 로 본다.
    let parsed = reqwest::Url::parse(u)
        .ok()
        .filter(|p| p.has_host())
        .or_else(|| reqwest::Url::parse(&format!("http://{u}")).ok());
    let Some(host) = parsed.as_ref().and_then(|p| p.host_str()) else {
        return true; // 해석할 수 없으면 원격으로 본다.
    };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().map_or(false, |ip| ip.is_loopback());
    !loopback
}

/// 이미지 블록 송신 판정 — 원본 `decideVisionInput`.
/// `auto` 는 원격에 보내지 않는다(캡처에 토큰·경로가 들어있을 수 있음).
pub fn decide_vision_input(vision_input: &Value, base_url: &str) -> VisionDecision {
    let mode = normalize_vision_input(vision_input).unwrap_or(VisionInputMode::Auto);
    match mode {
        VisionInputMode::Off => VisionDecision::NoSend { reason: "off" },
        VisionInputMode::On => VisionDecision::Send,
        VisionInputMode::Auto => {
            if is_remote_endpoint(base_url) {
                VisionDecision::NoSend {
                    reason: "remote-needs-consent",
                }
            } else {
                VisionDecision::Send
            }
        }
    }
}

/// 편의 래퍼 — 원본 `shouldSendImages`.
pub fn should_send_images(vision_input: &Value, base_url: &str) -> bool {
    matches!(decide_vision_input(vision_input, base_url), VisionDecision::Send)
}

// ================================================================ OAuth TokenStore (C13)

/// OAuth 토큰 세트 — 원본 `OAuthTokenSet`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct OAuthTokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// 파일 OAuth 토큰 저장소 — 원본 `FileOAuthTokenStore`(0600).
#[derive(Debug, Clone)]
pub struct FileOAuthTokenStore {
    file_path: std::path::PathBuf,
}

impl FileOAuthTokenStore {
    pub fn new(file_path: &Path) -> Self {
        FileOAuthTokenStore {
            file_path: file_path.to_path_buf(),
        }
    }

    /// 로드 — 파일 없거나 accessToken 비어 있으면 None.
    pub fn load(&self) -> Option<OAuthTokenSet> {
        let raw = std::fs::read_to_string(&self.file_path).ok()?;
        let t: OAuthTokenSet = serde_json::from_str(&raw).ok()?;
        if t.access_token.is_empty() {
            return None;
        }
        Some(t)
    }

    /// 저장 — 디렉터리 생성 + JSON (SEC-H03: Unix 0600 원자적 쓰기).
    pub fn save(&self, tokens: &OAuthTokenSet) -> std::io::Result<()> {
        let raw = serde_json::to_string_pretty(tokens)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        crate::storage::atomic_write_secret(&self.file_path, raw.as_bytes())
    }

    /// 삭제.
    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.file_path);
    }
}

/// PKCE 세션 — 원본 `OAuthPkceSession`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OAuthPkceSession {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
    pub authorization_url: String,
}

/// OAuth Flow — 원본 `OAuthFlow` (PKCE authorization-code 흐름).
///
/// 명세 책임: URL 준비 → code 교환 → 저장. 원본 `OAuthFlow.ts` 는 브라우저를 열지
/// 않는다 ("네트워크 호출은 하지 않는다 — 브라우저로 열 URL만 준비") — 여는 것과
/// callback 코드는 호출자 몫이다. 여기선 그 두 개를 주입점으로 받는다.
pub struct OAuthFlow {
    pub client_id: String,
    pub client_secret: String,
    pub authorization_url: String,
    pub token_url: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    /// 원본 `timeoutMs` — 기본 30,000ms.
    pub timeout_ms: u64,
}

/// 원본 `DEFAULT_TIMEOUT_MS`.
pub const OAUTH_DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// tokenRequest 용 fetcher — 원본 `options.fetcher` 주입점 (테스트는 주입으로 결정적 검증).
/// (url, form params, timeout) → (status, body).
pub type OAuthFetcher = std::boxed::Box<
    dyn Fn(&str, &[(String, String)], std::time::Duration) -> Result<(u16, String), String> + Send + Sync,
>;

/// 브라우저 열기 주입점 — 원본 `OAuthFlow.ts` 는 브라우저를 열지 않는다 (URL 만 준비).
/// 여는 것은 호출자 몫이라 주입으로 받는다 (기본: 실제 프로세스 시작).
pub type BrowserOpener =
    std::boxed::Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

impl OAuthFlow {
    pub fn new(
        client_id: &str,
        client_secret: &str,
        authorization_url: &str,
        token_url: &str,
        redirect_uri: &str,
        scopes: &[&str],
    ) -> Self {
        OAuthFlow {
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            authorization_url: authorization_url.to_string(),
            token_url: token_url.to_string(),
            redirect_uri: redirect_uri.to_string(),
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            timeout_ms: OAUTH_DEFAULT_TIMEOUT_MS,
        }
    }

    /// 원본 `start(state = randomUrlSafe(24))` — 64바이트 verifier → SHA-256 S256
    /// challenge → `response_type`/`client_id`/`redirect_uri`/`code_challenge(+method)`/
    /// `state`(+선택 `scope`) URL 조립. 네트워크 호출 없음.
    pub fn start(&self, state: Option<&str>) -> OAuthPkceSession {
        let verifier = random_url_safe(64);
        let challenge = pkce_challenge(&verifier);
        let state = state
            .map(|s| s.to_string())
            .unwrap_or_else(|| random_url_safe(24));
        let mut params: Vec<(String, String)> = vec![
            ("response_type".into(), "code".into()),
            ("client_id".into(), self.client_id.clone()),
            ("redirect_uri".into(), self.redirect_uri.clone()),
            ("code_challenge".into(), challenge.clone()),
            ("code_challenge_method".into(), "S256".into()),
            ("state".into(), state.clone()),
        ];
        if !self.scopes.is_empty() {
            params.push(("scope".into(), self.scopes.join(" ")));
        }
        OAuthPkceSession {
            verifier,
            challenge,
            state,
            authorization_url: build_url(&self.authorization_url, &params),
        }
    }

    /// 원본 `exchangeCode` — authorization_code grant, store 있으면 저장.
    /// verifier 는 `start` 가 만든 것 (PKCE — code_verifier 필수).
    pub fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        fetcher: &OAuthFetcher,
        store: Option<&FileOAuthTokenStore>,
    ) -> Result<OAuthTokenSet, String> {
        let params = vec![
            ("grant_type".into(), "authorization_code".into()),
            ("code".into(), code.to_string()),
            ("client_id".into(), self.client_id.clone()),
            ("redirect_uri".into(), self.redirect_uri.clone()),
            ("code_verifier".into(), verifier.to_string()),
        ];
        let tokens = self.token_request(&params, fetcher)?;
        if let Some(store) = store {
            store.save(&tokens).map_err(|e| e.to_string())?;
        }
        Ok(tokens)
    }

    /// 원본 `refresh` — refresh_token grant, 동일 처리.
    pub fn refresh(
        &self,
        refresh_token: &str,
        fetcher: &OAuthFetcher,
        store: Option<&FileOAuthTokenStore>,
    ) -> Result<OAuthTokenSet, String> {
        let params = vec![
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), refresh_token.to_string()),
            ("client_id".into(), self.client_id.clone()),
        ];
        let tokens = self.token_request(&params, fetcher)?;
        if let Some(store) = store {
            store.save(&tokens).map_err(|e| e.to_string())?;
        }
        Ok(tokens)
    }

    /// 원본 `tokenRequest` — form POST, 자체 타임아웃 (상위 abort 는 이 빌드에서 async
    /// 시그널이 없어 타임아웃만 합성), fetch 실패가 타임아웃에서 왔으면 일반화 메시지.
    /// 응답 본문은 같은 타임아웃으로 읽는다. 실패 응답은 디버그일 때만 마스킹된 본문.
    /// 성공 시 access_token 필수, expires_in 있으면 expiresAt = 지금 + 초.
    fn token_request(
        &self,
        params: &[(String, String)],
        fetcher: &OAuthFetcher,
    ) -> Result<OAuthTokenSet, String> {
        let timeout_ms = self.timeout_ms.max(1);
        let (status, body) = fetcher(&self.token_url, params, std::time::Duration::from_millis(timeout_ms))
            .map_err(|e| {
                // 원본: 컨트롤러가 abort 상태면 일반화, 아니면 원본 에러 그대로.
                if e == "timed out" {
                    format!("OAuth token request aborted or timed out after {timeout_ms}ms")
                } else {
                    e
                }
            })?;
        if status == 0 {
            return Err(format!("OAuth token request aborted or timed out after {timeout_ms}ms"));
        }
        if status >= 400 {
            if std::env::var("CONNECT_CODE_DEBUG").ok().as_deref() == Some("1") {
                eprintln!(
                    "OAuth token request failed ({status}): {}",
                    redact_oauth_error_body(&body).chars().take(500).collect::<String>()
                );
            }
            return Err(format!("OAuth token request failed: HTTP {status}"));
        }
        let parsed: Value = serde_json::from_str(&body)
            .map_err(|_| "OAuth token response is not JSON".to_string())?;
        let access_token = parsed
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or("OAuth token response missing access_token")?
            .to_string();
        Ok(OAuthTokenSet {
            access_token,
            refresh_token: parsed.get("refresh_token").and_then(|v| v.as_str()).map(String::from),
            token_type: parsed.get("token_type").and_then(|v| v.as_str()).map(String::from),
            expires_at: parsed
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .map(|secs| iso_ahead(secs)),
            scope: parsed.get("scope").and_then(|v| v.as_str()).map(String::from),
        })
    }

    /// authorization URL 생성 — 원본 `getAuthorizationUrl`.
    /// scope 는 space 로 join, state 는 UUID.
    pub fn get_authorization_url(&self) -> String {
        let scope = self.scopes.join(" ");
        let state = uuid::Uuid::new_v4().to_string();
        format!(
            "{}?client_id={}&redirect_uri={}&scope={}&response_type=code&state={}",
            self.authorization_url,
            self.client_id,
            self.redirect_uri,
            scope,
            state
        )
    }

    /// 브라우저로 URL 열기 — 실제 프로세스 시작 (창·mac·linux 각 플랫폼 명령).
    /// 원본 `OAuthFlow.ts` 는 이 단계가 없고 호출자가 연다 — 주입점 `opener` 의 기본값.
    pub fn open_browser(&self, url: &str) -> Result<(), String> {
        default_open_browser(url)
    }

    /// callback 대기 — 로컬 HTTP 서버를 열어 redirect_uri 포트에서 받는다.
    /// 쿼리의 `code` 를 반환하고, 브라우저 쪽에는 200 을 내려준다 (원본 흐름).
    pub fn wait_for_callback(&self, timeout_secs: u64) -> Result<String, String> {
        self.wait_for_callback_with_state(timeout_secs, None)
    }

    /// SEC-M06: OAuth callback 수신 시 읽기 타임아웃을 설정하고, 기대 `state` 가 주어지면
    /// 상수 시간 비교로 CSRF state 일치를 강제 검증한다.
    pub fn wait_for_callback_with_state(
        &self,
        timeout_secs: u64,
        expected_state: Option<&str>,
    ) -> Result<String, String> {
        let port = callback_port(&self.redirect_uri)?;
        let addr = format!("127.0.0.1:{port}");
        let listener = std::net::TcpListener::bind(&addr)
            .map_err(|e| format!("callback server bind failed on {addr}: {e}"))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.max(1));
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        use std::io::{Read, Write};
        let (code, state_verified) = loop {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return Err(format!("callback wait timed out after {timeout_secs}s"));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(e) => return Err(format!("callback wait failed: {e}")),
                }
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let Ok(n) = stream.read(&mut buf) else { continue };
            if n == 0 {
                continue;
            }
            let request = String::from_utf8_lossy(&buf[..n]);
            // 요청 라인: "GET /callback?code=...&state=... HTTP/1.1".
            let path = request
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("");
            let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
            let pairs = form_pairs(query);
            let has_code_or_error = pairs.iter().any(|(k, _)| k == "code" || k == "error");
            if !has_code_or_error {
                // 브라우저 favicon/preconnect 요청은 버리고 본 callback 을 계속 기다린다.
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            if let Some(expected) = expected_state.filter(|s| !s.is_empty()) {
                let got = pairs
                    .iter()
                    .find(|(k, _)| k == "state")
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("");
                let eq = {
                    let a = got.as_bytes();
                    let b = expected.as_bytes();
                    let len_eq = a.len() == b.len();
                    let max_len = a.len().max(b.len());
                    let mut diff = 0u8;
                    for i in 0..max_len {
                        let ab = if i < a.len() { a[i] } else { 0 };
                        let bb = if i < b.len() { b[i] } else { 0 };
                        diff |= ab ^ bb;
                    }
                    len_eq && diff == 0
                };
                if !eq {
                    let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\ninvalid oauth state\n");
                    return Err("callback state mismatch".to_string());
                }
            }
            if let Some((_, err)) = pairs.iter().find(|(k, _)| k == "error") {
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\noauth error\n");
                return Err(format!("oauth callback error: {err}"));
            }
            if let Some(code) = pairs.into_iter().find(|(k, _)| k == "code").map(|(_, v)| v) {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nyou can close this window\n");
                break (code, true);
            }
        };
        let _ = state_verified;
        Ok(code)
    }

    /// 전체 OAuth flow (인벤토리 기준 3단계) — URL 준비 → 브라우저 열기 → callback
    /// 대기 → code 교환 → TokenStore 저장. 각 단계는 주입점으로 대체 가능하고
    /// (원본도 fetcher 주입), 기본값은 실제 동작 (프로세스 시작·로컬 서버·실제 HTTP).
    pub fn run_flow(
        &self,
        token_store: &FileOAuthTokenStore,
        opener: &BrowserOpener,
        callback: &dyn Fn(&OAuthFlow) -> Result<String, String>,
        fetcher: &OAuthFetcher,
    ) -> Result<OAuthTokenSet, String> {
        let session = self.start(None);
        opener(&session.authorization_url)?;
        let code = callback(self)?;
        let tokens = self.exchange_code(&code, &session.verifier, fetcher, Some(token_store))?;
        Ok(tokens)
    }
}

// ---------------------------------------------------------------- OAuth 헬퍼 (원본 규칙)

/// 원본 `base64Url` — `+`→`-`, `/`→`_`, 말기 패딩 제거.
fn base64url(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 원본 `randomUrlSafe(n)` — n 바이트 랜덤 → base64url.
/// (getrandom 의존성 없음 — uuid v4 는 이 빌드의 랜덤 원천이다.)
fn random_url_safe(bytes: usize) -> String {
    let mut pool: Vec<u8> = Vec::new();
    while pool.len() < bytes {
        let id = uuid::Uuid::new_v4();
        pool.extend_from_slice(id.as_bytes());
    }
    base64url(&pool[..bytes])
}

/// 원본 `pkceChallenge` — SHA-256(verifier) → base64url.
fn pkce_challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(verifier.as_bytes());
    base64url(&h.finalize())
}

/// URL 조립 — 원본 `url.searchParams.set` 규칙 (value 는 percent-encoding).
fn build_url(endpoint: &str, params: &[(String, String)]) -> String {
    let q: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", form_encode(v)))
        .collect();
    let joiner = if endpoint.contains('?') { "&" } else { "?" };
    format!("{endpoint}{joiner}{}", q.join("&"))
}

/// application/x-www-form-urlencoded 인코딩 (application 에는 공백 `+` 가 아니라 %20).
fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// form body → 페어 목록 (원본 `new URLSearchParams(params)` 의 본문과 같은 규칙).
pub fn form_pairs(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (form_decode(k), form_decode(v))
        })
        .collect()
}

fn form_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 원본 `redactOAuthErrorBody` — JSON 키·form 키 둘 다 [redacted].
fn redact_oauth_error_body(value: &str) -> String {
    use regex::Regex;
    let json_kv = Regex::new(r#"("(?:access_token|refresh_token|code|code_verifier|state)"\s*:\s*")[^"]+"#).unwrap();
    let form_kv = Regex::new(r"\b(access_token|refresh_token|code|code_verifier|state)=([^&\s]+)").unwrap();
    let out = json_kv.replace_all(value, "${1}[redacted]");
    form_kv
        .replace_all(&out, |c: &regex::Captures| format!("{}=[redacted]", &c[1]))
        .into_owned()
}

/// 원본 `Date.now() + expires_in*1000` → ISO 문자열.
pub fn iso_ahead(secs: i64) -> String {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64 + secs)
        .unwrap_or(secs);
    // chrono 의존성 없이 epoch 초 → UTC (날짜 계산은 civil days algorithm).
    days_to_iso(at)
}

fn days_to_iso(epoch_secs: i64) -> String {
    let days = (epoch_secs.div_euclid(86_400)) as i64;
    let rem = epoch_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant civil_from_days (Zeller 식의 정수판).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// redirect_uri 의 포트 (없으면 80 — 원본 flow 는 localhost redirect 를 쓴다).
fn callback_port(redirect_uri: &str) -> Result<u16, String> {
    let after = redirect_uri
        .split_once("://")
        .map(|(_, r)| r)
        .ok_or("redirect_uri is not a URL")?;
    let hostport = after.split('/').next().unwrap_or("");
    // `http://[::1]:8080/cb` — 대괄호 안의 콜론은 포트 구분자가 아니다(plan/43 R-27).
    let port_part = match hostport.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(_, tail)| tail).and_then(|tail| tail.strip_prefix(':')),
        None => hostport.split_once(':').map(|(_, p)| p),
    };
    match port_part {
        Some(p) => p
            .parse::<u16>()
            .map_err(|_| format!("redirect_uri port is not valid: {p}")),
        None => Ok(80),
    }
}

/// 기본 fetcher — 실제 HTTP POST (form-urlencoded). 원본 `options.fetcher ?? fetch`.
/// (url, form params, timeout) → (status, body). 실패 시 Err — 타임아웃이면 "timed out".
pub fn default_oauth_fetcher(
    url: &str,
    params: &[(String, String)],
    timeout: std::time::Duration,
) -> Result<(u16, String), String> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let client = crate::http_pool::shared_blocking_client();
            let resp = client
                .post(url)
                .timeout(timeout)
                .form(params)
                .send()
                .map_err(|e| {
                    if e.is_timeout() {
                        "timed out".to_string()
                    } else {
                        e.to_string()
                    }
                })?;
            let status = resp.status().as_u16();
            // S-05: 토큰 응답은 수 KB 다 — 제한 시간 동안 끝없이 쏟아 내는 서버가 메모리를 채우지 못하게 1MiB 까지만 읽는다.
            const MAX_OAUTH_RESPONSE_BYTES: u64 = 1024 * 1024;
            let mut raw = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(resp, MAX_OAUTH_RESPONSE_BYTES + 1), &mut raw)
                .map_err(|e| e.to_string())?;
            if raw.len() as u64 > MAX_OAUTH_RESPONSE_BYTES {
                return Err("token endpoint response too large".to_string());
            }
            Ok((status, String::from_utf8_lossy(&raw).into_owned()))
        })
        .join()
        .unwrap_or_else(|_| Err("oauth worker thread panicked".to_string()))
    })
}

/// 플랫폼 브라우저 열기 — SEC-M06: `cmd /c start` 대신 스킴 검증 + Windows `rundll32.exe` 절대경로 사용.
pub fn default_open_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\'')
    {
        return Err("refusing to open unsafe browser URL".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| format!("invalid browser URL: {e}"))?;
    let allowed = match parsed.scheme() {
        "https" => true,
        "http" => matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    };
    if !allowed {
        return Err(format!("refusing to open non-HTTPS browser URL: {}", parsed.scheme()));
    }
    let (cmd, args): (String, Vec<String>) = if cfg!(windows) {
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let rundll = std::path::PathBuf::from(sys_root)
            .join("System32")
            .join("rundll32.exe");
        (
            rundll.to_string_lossy().to_string(),
            vec!["url.dll,FileProtocolHandler".into(), parsed.to_string()],
        )
    } else if cfg!(target_os = "macos") {
        ("open".to_string(), vec![parsed.to_string()])
    } else {
        ("xdg-open".to_string(), vec![parsed.to_string()])
    };
    let mut command = std::process::Command::new(&cmd);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // 지금 켜지는 브라우저가 데스크톱 창과 함께 끝나지 않게 한다.
    #[cfg(windows)]
    let child = crate::process_tree::spawn_outside_job(&mut command, 0);
    #[cfg(not(windows))]
    let child = command.spawn();
    let mut child = child.map_err(|e| format!("cannot open browser ({cmd}): {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    return Err(format!("browser open failed ({cmd})"));
                }
                return Ok(());
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("browser wait failed ({cmd}): {e}")),
        }
    }
}

// ================================================================ PluginLoader (C13)

/// 플러그인 로드 결과 — 원본 `PluginLoadResult`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginLoadResult {
    pub loaded: Vec<crate::plugin::PluginManifest>,
    pub diagnostics: Vec<String>,
}

/// 플러그인 로드 — 원본 `PluginLoader::load`.
/// `manifests` 는 이미 파싱된 매니페스트(경로 순서). 도구 이름 충돌 감지.
pub fn load_plugins(manifests: &[(String, Result<crate::plugin::PluginManifest, String>)]) -> PluginLoadResult {
    let mut loaded = Vec::new();
    let mut diagnostics = Vec::new();
    let mut tool_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (path, result) in manifests {
        match result {
            Ok(m) => {
                // 도구 이름 충돌.
                let collision = m.tools.iter().any(|t| !tool_names.insert(t.name.clone()));
                if collision {
                    diagnostics.push(format!("{path}: tool collision"));
                    continue;
                }
                loaded.push(m.clone());
            }
            Err(e) => {
                diagnostics.push(format!("{path}: {e}"));
            }
        }
    }
    PluginLoadResult {
        loaded,
        diagnostics,
    }
}

/// 플러그인 샌드박스 — 원본 `PluginSandbox`.
/// 외부 프로세스에서 플러그인 실행(샌드박스).
pub struct PluginSandbox {
    pub plugin_name: String,
    pub process: Option<std::process::Child>,
}

impl PluginSandbox {
    /// 새 샌드박스 생성 — 플러그인 외부 프로세스를 stdio 파이프 연결 상태로 시작한다 (`QA14-09`).
    pub fn new(plugin_name: &str, command: &str, args: &[String]) -> Result<Self, String> {
        let mut cmd = std::process::Command::new(command);
        cmd.args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let process = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn plugin '{}': {}", plugin_name, e))?;
        Ok(PluginSandbox {
            plugin_name: plugin_name.to_string(),
            process: Some(process),
        })
    }

    /// 플러그인 호출 — JSON-RPC 요청 전송 후 타임아웃·줄 단위 읽기로 응답을 받는다 (`QA14-09`).
    pub fn call(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
        const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
        let plugin_name = self.plugin_name.clone();
        let Some(process) = &mut self.process else {
            return Err(format!("Plugin '{}' is not running", self.plugin_name));
        };
        if let Some(stdin) = process.stdin.as_mut() {
            let request = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params
            });
            let request_str = serde_json::to_string(&request).unwrap() + "\n";
            use std::io::Write;
            stdin
                .write_all(request_str.as_bytes())
                .map_err(|e| format!("Failed to write to plugin '{}': {}", plugin_name, e))?;
            stdin
                .flush()
                .map_err(|e| format!("Failed to flush plugin '{}': {}", plugin_name, e))?;
        } else {
            return Err(format!("Plugin '{}' has no stdin", plugin_name));
        }
        let Some(stdout) = process.stdout.take() else {
            return Err(format!("Plugin '{}' has no stdout", plugin_name));
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Read};
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let res = (&mut reader)
                .take((MAX_RESPONSE_BYTES + 1) as u64)
                .read_line(&mut line)
                .map(|n| (n, line));
            let _ = tx.send((res, reader.into_inner()));
        });
        match rx.recv_timeout(CALL_TIMEOUT) {
            Ok((Ok((n, line)), stdout_back)) => {
                process.stdout = Some(stdout_back);
                if n == 0 {
                    return Err(format!("Plugin '{}' returned no response", plugin_name));
                }
                if line.len() > MAX_RESPONSE_BYTES {
                    return Err(format!(
                        "Plugin '{}' response exceeded {} bytes",
                        plugin_name, MAX_RESPONSE_BYTES
                    ));
                }
                serde_json::from_str(line.trim())
                    .map_err(|e| format!("Failed to parse plugin '{}' response: {}", plugin_name, e))
            }
            Ok((Err(e), stdout_back)) => {
                process.stdout = Some(stdout_back);
                Err(format!("Failed to read from plugin '{}': {}", plugin_name, e))
            }
            Err(_) => {
                crate::tools::kill_process_tree(process.id());
                let _ = process.kill();
                let _ = process.wait();
                Err(format!(
                    "Plugin '{}' timed out after {}s",
                    plugin_name,
                    CALL_TIMEOUT.as_secs()
                ))
            }
        }
    }

    /// 플러그인 종료.
    pub fn shutdown(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

/// 동적 플러그인 로더 — 원본 `DynamicPluginLoader`.
/// 플러그인 파일에서 매니페스트 로드 + 샌드박스 생성.
pub struct DynamicPluginLoader {
    pub plugins: std::collections::HashMap<String, PluginSandbox>,
}

impl DynamicPluginLoader {
    pub fn new() -> Self {
        DynamicPluginLoader {
            plugins: std::collections::HashMap::new(),
        }
    }

    /// 플러그인 로드 — 매니페스트 파일에서 설정 로드 + 샌드박스 생성.
    pub fn load_plugin(&mut self, manifest_path: &std::path::Path) -> Result<String, String> {
        let manifest_raw = std::fs::read_to_string(manifest_path)
            .map_err(|e| format!("Failed to read manifest '{}': {}", manifest_path.display(), e))?;
        let manifest: crate::plugin::PluginManifest = crate::plugin::parse_manifest(&manifest_raw)
            .map_err(|e| format!("Failed to parse manifest '{}': {}", manifest_path.display(), e))?;
        // 샌드박스 생성.
        let sandbox = PluginSandbox::new(
            &manifest.name,
            &manifest.entry,
            &[],
        )
        .map_err(|e| format!("Failed to create sandbox for '{}': {}", manifest.name, e))?;
        self.plugins.insert(manifest.name.clone(), sandbox);
        Ok(manifest.name)
    }

    /// 플러그인 호출.
    pub fn call_plugin(&mut self, plugin_name: &str, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        if let Some(sandbox) = self.plugins.get_mut(plugin_name) {
            sandbox.call(method, params)
        } else {
            Err(format!("Plugin '{}' not loaded", plugin_name))
        }
    }

    /// 모든 플러그인 종료.
    pub fn shutdown_all(&mut self) {
        for (_, sandbox) in self.plugins.iter_mut() {
            sandbox.shutdown();
        }
    }
}

// ================================================================ telemetry span (C13)

/// 텔레메트리 스팬 — 원본 `OtelSpan`(핵심). 시작/종료 + 소요.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SpanRecord {
    pub name: String,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    #[serde(default)]
    pub attributes: Value,
}

impl SpanRecord {
    pub fn new(name: &str, start_ms: u64) -> Self {
        SpanRecord {
            name: name.to_string(),
            start_ms,
            end_ms: None,
            attributes: Value::Object(serde_json::Map::new()),
        }
    }

    /// 종료 — 소요 ms.
    pub fn end(&mut self, end_ms: u64) {
        self.end_ms = Some(end_ms);
    }

    /// 소요 ms — 미종료면 0.
    pub fn duration_ms(&self) -> u64 {
        self.end_ms
            .map(|e| e.saturating_sub(self.start_ms))
            .unwrap_or(0)
    }

    /// OTLP JSON 형식으로 직렬화 — 원본 `OtelSpan.toOtlpJson`.
    /// OTLP Span 프로토콜 메시지(JSON 인코딩).
    pub fn to_otlp_json(&self) -> String {
        let span_id_str = uuid::Uuid::new_v4().to_string().replace("-", "");
        let trace_id_str = uuid::Uuid::new_v4().to_string().replace("-", "");

        let mut attributes_array = Vec::new();
        if let Value::Object(map) = &self.attributes {
            for (key, value) in map {
                attributes_array.push(json!({
                    "key": key,
                    "value": { "stringValue": value.as_str().unwrap_or("") }
                }));
            }
        }

        let end_time = self.end_ms.map(|e| (e * 1_000_000).to_string()).unwrap_or_default();

        let otlp_span = json!({
            "traceId": trace_id_str,
            "spanId": span_id_str,
            "parentSpanId": "",
            "name": self.name,
            "kind": 1,
            "startTimeUnixNano": (self.start_ms * 1_000_000).to_string(),
            "endTimeUnixNano": end_time,
            "attributes": attributes_array,
            "status": { "code": 1 }
        });

        serde_json::to_string(&otlp_span).unwrap_or_default()
    }
}

/// 원본 `SENSITIVE_PATTERNS` — 속성 키가 하나라도 매치하면 span 에 담지 않는다
/// (의도적으로 넓게 — `file` 을 포함한 이름은 실제 파일 내용이 아니어도 전부 차단).
/// 대소문자 무시 부분일치.
fn is_safe_attribute_key(key: &str) -> bool {
    // 원본 8패턴 — api[_-]?key 는 정규식이라 3가지 리터럴로 풀었다 (아래 목록은 그 합).
    const SENSITIVE_PATTERNS: [&str; 10] = [
        "prompt",
        "message",
        "content",
        "secret",
        "apikey",
        "api_key",
        "api-key",
        "token",
        "password",
        "file",
    ];
    let k = key.to_lowercase();
    !SENSITIVE_PATTERNS.iter().any(|p| k.contains(p))
}

/// 원본 `OtelStatusState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OtelStatusState {
    Disabled,
    MissingEndpoint,
    Configured,
}

/// 원본 `OtelStatus`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OtelStatus {
    pub enabled: bool,
    pub state: OtelStatusState,
    pub message: String,
}

/// 원본 `DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF` / `..._REFRESH_TOKEN_REF`.
pub const DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF: &str = "CONNECT_CODE_ANTHROPIC_BEARER";
pub const DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF: &str = "CONNECT_CODE_ANTHROPIC_REFRESH_TOKEN";

/// 원본 `oauthConfigStatus` / `oauthStatus` — 설정 판정 + secrets 실존 확인.
/// 상태 순서: disabled → invalid_profile → unsupported_profile → refresh_failed →
/// configured → (+secrets) missing_access_token → (만료) missing_refresh_token/refresh_required.
pub fn oauth_config_status(settings: &Value) -> Value {
    oauth_config_status_inner(settings)
}

/// 원본 `oauthStatus(settings, secrets)` — 설정 판정이 configured 면 secrets 를 조회한다.
/// (secrets 타입은 integrations::SecretsLookup — 여기선 콜백으로 받는다.)
pub fn oauth_status_with_secrets(
    settings: &Value,
    secrets: Option<&(dyn Fn(&str) -> Option<String> + Send + Sync)>,
) -> Value {
    let status = oauth_config_status_inner(settings);
    if status["state"] != "configured" || secrets.is_none() {
        return status;
    }
    let secrets = secrets.unwrap();
    let access_ref = status["accessTokenRef"].as_str().unwrap().to_string();
    let refresh_ref = status["refreshTokenRef"].as_str().unwrap().to_string();
    let base = |state: &str, message: String| {
        json!({
            "enabled": true,
            "state": state,
            "profileId": status["profileId"],
            "accessTokenRef": access_ref,
            "refreshTokenRef": refresh_ref,
            "expiresAt": status["expiresAt"],
            "message": message
        })
    };
    if secrets(&access_ref).filter(|t| !t.is_empty()).is_none() {
        return base(
            "missing_access_token",
            format!("Anthropic OAuth is enabled but access token is missing from secret ref {access_ref}."),
        );
    }
    if !is_expired_oauth(status["expiresAt"].as_str()) {
        let pid = status["profileId"].as_str().unwrap_or("");
        return base(
            "configured",
            format!("Anthropic OAuth bearer token is configured for profile {pid}."),
        );
    }
    if secrets(&refresh_ref).filter(|t| !t.is_empty()).is_none() {
        return base(
            "missing_refresh_token",
            format!("Anthropic OAuth access token is expired and refresh token is missing from secret ref {refresh_ref}."),
        );
    }
    base(
        "refresh_required",
        format!("Anthropic OAuth access token is expired; refresh token ref {refresh_ref} is configured for refresh."),
    )
}

fn oauth_config_status_inner(settings: &Value) -> Value {
    let oauth = settings.get("optional").and_then(|o| o.get("oauth"));
    let get = |k: &str| {
        oauth
            .and_then(|o| o.get(k))
            .and_then(|v| v.as_str().map(String::from))
    };
    let enabled = oauth
        .and_then(|o| o.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let access_ref = get("accessTokenRef").unwrap_or_else(|| DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF.to_string());
    let refresh_ref = get("refreshTokenRef").unwrap_or_else(|| DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF.to_string());
    let profile_id = get("profileId").unwrap_or_else(|| {
        settings
            .get("activeProfileId")
            .and_then(|v| v.as_str())
            .unwrap_or("default")
            .to_string()
    });
    let expires_at = get("expiresAt");
    let base = |state: &str, en: bool, message: String| {
        json!({
            "enabled": en,
            "state": state,
            "profileId": profile_id,
            "accessTokenRef": access_ref,
            "refreshTokenRef": refresh_ref,
            "expiresAt": expires_at.map(|v| json!(v)).unwrap_or(Value::Null),
            "message": message
        })
    };
    if !enabled {
        return base("disabled", false, "OAuth is disabled. API key authentication is active.".into());
    }
    let profile = settings
        .get("profiles")
        .and_then(|p| p.as_array())
        .unwrap_or(&vec![])
        .iter()
        .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(profile_id.as_str()))
        .cloned();
    let Some(profile) = profile else {
        return base("invalid_profile", true, format!("OAuth profile {profile_id} is not configured."));
    };
    let engine = profile.get("engine").and_then(|v| v.as_str()).unwrap_or("");
    if engine != "anthropic" {
        return base(
            "unsupported_profile",
            true,
            format!("OAuth currently supports Anthropic profiles only; profile {profile_id} uses {engine}."),
        );
    }
    if let Some(err) = oauth.and_then(|o| o.get("lastRefreshError")).and_then(|v| v.as_str()) {
        return base(
            "refresh_failed",
            true,
            format!("Anthropic OAuth token refresh failed: {} Re-authenticate or replace the refresh token secret.", redact_secret_text(err)),
        );
    }
    base(
        "configured",
        true,
        format!("Anthropic OAuth is enabled for profile {profile_id}; token secrets are checked by /doctor or /oauth status."),
    )
}

/// 원본 `oauthStatusText`.
pub fn oauth_status_text(status: &Value) -> String {
    format!(
        "oauth: {} - {}",
        status["state"].as_str().unwrap_or(""),
        status["message"].as_str().unwrap_or("")
    )
}

/// 원본 `isExpired` — expiresAt 이 없으면 false, 파싱 가능하고 지금 이전이면 true.
fn is_expired_oauth(expires_at: Option<&str>) -> bool {
    let Some(s) = expires_at else { return false };
    parse_iso_secs(s)
        .map(|secs| secs <= now_secs())
        .unwrap_or(false)
}

/// ISO 문자열 → epoch 초 (chrono 없이 — 파싱 실패 시 None).
fn parse_iso_secs(s: &str) -> Option<i64> {
    // "YYYY-MM-DDTHH:MM:SSZ" 만 (원본 expiresAt 는 이 형식 — p12 에서도 이렇게 쓴다).
    // W-05: 아래에서 바이트 위치로 자르므로 비ASCII 문자가 끼면 글자 중간을 자르다 패닉한다.
    if !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let n = |a: usize, z: usize| s[a..z].parse::<i64>().ok();
    let (y, mo, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, se) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    let days = days_from_civil(y, mo as u32, d as u32);
    Some(days * 86_400 + h * 3_600 + mi * 60 + se)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Howard Hinnant civil_from_civil (days_from_civil — civil_from_days 의 역).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as i64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 원본 `redactSecretText` — Bearer·sk-·24자 이상 토큰을 [REDACTED] 로.
fn redact_secret_text(value: &str) -> String {
    use regex::Regex;
    let bearer = Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._~+/=-]+").unwrap();
    let sk = Regex::new(r"sk-[A-Za-z0-9_-]{8,}").unwrap();
    let long = Regex::new(r"[A-Za-z0-9_-]{24,}").unwrap();
    let out = bearer.replace_all(value, "Bearer [REDACTED]");
    let out = sk.replace_all(&out, "[REDACTED]");
    long.replace_all(&out, "[REDACTED]").into_owned()
}

/// 원본 `otelStatus(settings)` — disabled → missing_endpoint → configured.
/// 설정 경로는 `optional.otel.{enabled,endpoint}`.
pub fn otel_status(settings: &Value) -> OtelStatus {
    // Q-43: 내보내기(`agent.rs::otlp_endpoint`)·도구 노출(`tools.rs`)과 같이 최상위 `otel` 도 읽는다 —
    // 예전엔 `optional.otel` 만 봐서 `otel.enabled` 로 켠 사용자에게 "disabled" 로 보였다.
    let otel = settings
        .get("optional")
        .and_then(|o| o.get("otel"))
        .or_else(|| settings.get("otel"));
    let enabled = otel
        .and_then(|o| o.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !enabled {
        return OtelStatus {
            enabled: false,
            state: OtelStatusState::Disabled,
            message: "OpenTelemetry is disabled.".into(),
        };
    }
    let endpoint = otel
        .and_then(|o| o.get("endpoint"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if endpoint.is_empty() {
        return OtelStatus {
            enabled: true,
            state: OtelStatusState::MissingEndpoint,
            message: "OpenTelemetry is enabled but no endpoint is configured.".into(),
        };
    }
    OtelStatus {
        enabled: true,
        state: OtelStatusState::Configured,
        message: "OpenTelemetry endpoint is configured.".into(),
    }
}

/// 원본 `otelStatusText`.
pub fn otel_status_text(status: &OtelStatus) -> String {
    let state = match status.state {
        OtelStatusState::Disabled => "disabled",
        OtelStatusState::MissingEndpoint => "missing_endpoint",
        OtelStatusState::Configured => "configured",
    };
    format!("otel: {state} - {}", status.message)
}

/// 원본 `OtelWrapper` — 민감 키 필터 + 활성화 상태 판정 래퍼.
/// span *생성*(필터링 포함)은 활성화 여부와 무관하게 항상 일어나고, 배열에 *보관*되는
/// 것만 `isEnabled()` 로 게이트된다. 실제 전송은 `OtlpExporter` 가 한다 (원본은 이 파일
/// 안에 전송 코드가 없는 자리표시자 — Rust 는 인벤토리 기준대로 실제 전송).
pub struct OtelWrapper {
    settings: Value,
    spans: Vec<SpanRecord>,
}

impl OtelWrapper {
    pub fn new(settings: &Value) -> Self {
        OtelWrapper {
            settings: settings.clone(),
            spans: Vec::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        otel_status(&self.settings).state == OtelStatusState::Configured
    }

    pub fn status(&self) -> String {
        otel_status_text(&otel_status(&self.settings))
    }

    /// 안전한 속성으로 span 을 만든다 — 속성 전체가 아니라 개별 키만 드롭됨.
    pub fn span(&self, name: &str, safe_attributes: &Value) -> SpanRecord {
        let filtered = match safe_attributes {
            Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    if is_safe_attribute_key(k) {
                        out.insert(k.clone(), v.clone());
                    }
                }
                Value::Object(out)
            }
            other => other.clone(),
        };
        SpanRecord {
            name: name.to_string(),
            start_ms: now_ms_u64(),
            end_ms: None,
            attributes: filtered,
        }
    }

    /// 필터링된 span 을 만들고, 켜져 있을 때만 보관한다 (span 객체 자체는 항상 반환).
    pub fn record_span(&mut self, name: &str, safe_attributes: &Value) -> SpanRecord {
        let span = self.span(name, safe_attributes);
        if self.is_enabled() {
            self.spans.push(span.clone());
        }
        span
    }

    /// 지금까지 기록된 span 복사본.
    pub fn recorded_spans(&self) -> Vec<SpanRecord> {
        self.spans.clone()
    }

    /// 전송·턴 경계 뒤 누적된 span 을 비워 메모리 무한 증가 및 중복 전송을 막는다(P1-7).
    pub fn clear_spans(&mut self) {
        self.spans.clear();
    }
}

fn now_ms_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// OTLP 익스포터 — 원본 `OtlpExporter`.
/// SpanRecord 를 OTLP JSON 형식으로 직렬화하여 네트워크 전송.
pub struct OtlpExporter {
    endpoint: String,
}

impl OtlpExporter {
    /// 새 OTLP 익스포터 생성.
    pub fn new(endpoint: &str) -> Self {
        OtlpExporter {
            endpoint: endpoint.to_string(),
        }
    }

    /// OTLP 스팬 전송 — 원본 `OtlpExporter.export`.
    /// 실제 네트워크 전송은 `std::net::TcpStream` 사용.
    pub fn export(&self, spans: &[SpanRecord]) -> Result<(), String> {
        if spans.is_empty() {
            return Ok(());
        }

        // OTLP ExportTraceServiceRequest JSON 형식.
        let mut otlp_spans: Vec<Value> = Vec::new();
        for span in spans {
            otlp_spans.push(serde_json::from_str(&span.to_otlp_json())
                .map_err(|e| format!("OTLP serialization failed: {}", e))?);
        }

        let request = json!({
            "resourceSpans": [{
                "resource": {
                    "attributes": [
                        { "key": "service.name", "value": { "stringValue": "connect-code" } }
                    ]
                },
                "scopeSpans": [{
                    "spans": otlp_spans
                }]
            }]
        });

        let request_json = serde_json::to_string(&request)
            .map_err(|e| format!("OTLP request serialization failed: {}", e))?;

        // 실제 전송 — OTLP HTTP/JSON: 엔드포인트의 /v1/traces 로 POST. 원본 래퍼는
        // 전송 코드가 없는 자리표시자지만 이 빌드는 실제 전송한다 (인벤토리 기준).
        // 전송 실패로 run 을 멈추지 않는다 — telemetry 는 fire-and-forget (실패는
        // 되돌려주되 호출자가 무시할 수 있게 Ok 도 함께 돌려준다).
        let url = if self.endpoint.ends_with("/v1/traces") {
            self.endpoint.clone()
        } else {
            format!("{}/v1/traces", self.endpoint.trim_end_matches('/'))
        };
        let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            default_otlp_post(&url, &request_json, std::time::Duration::from_secs(5))
        }))
        .unwrap_or_else(|_| Err("OTLP transport panicked".to_string()));
        match sent {
            Ok(status) if (200..300).contains(&status) => Ok(()),
            Ok(status) => Err(format!("OTLP endpoint returned HTTP {status}")),
            Err(e) => Err(format!("OTLP send failed: {e}")),
        }
    }
}

/// OTLP POST (blocking) — 본문을 JSON 으로 보낸다. 실패 시 Err, 타임아웃은 "timed out".
pub fn default_otlp_post(
    url: &str,
    body: &str,
    timeout: std::time::Duration,
) -> Result<u16, String> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let client = crate::http_pool::shared_blocking_client();
            let resp = client
                .post(url)
                .timeout(timeout)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .map_err(|e| {
                    if e.is_timeout() {
                        "timed out".to_string()
                    } else {
                        e.to_string()
                    }
                })?;
            Ok(resp.status().as_u16())
        })
        .join()
        .unwrap_or_else(|_| Err("otlp worker thread panicked".to_string()))
    })
}

/// 바이트 배열을 16진수 문자열로 인코딩.
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_port_handles_ipv6_hosts_and_defaults() {
        // plan/43 R-27
        assert_eq!(callback_port("http://[::1]:8080/cb").unwrap(), 8080);
        assert_eq!(callback_port("http://localhost:9000/cb").unwrap(), 9000);
        assert_eq!(callback_port("http://[::1]/cb").unwrap(), 80);
        assert_eq!(callback_port("http://127.0.0.1/cb").unwrap(), 80);
        assert!(callback_port("http://[::1]:notaport/cb").is_err());
    }
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn normalize_vision_input_works() {
        assert_eq!(normalize_vision_input(&json!("auto")), Some(VisionInputMode::Auto));
        assert_eq!(normalize_vision_input(&json!("on")), Some(VisionInputMode::On));
        assert_eq!(normalize_vision_input(&json!("off")), Some(VisionInputMode::Off));
        assert_eq!(normalize_vision_input(&json!("bogus")), None);
        assert_eq!(normalize_vision_input(&json!(1)), None);
    }

    #[test]
    fn is_remote_endpoint_rules() {
        // 비어 있음 → 원격.
        assert!(is_remote_endpoint(""));
        // loopback → 로컬.
        assert!(!is_remote_endpoint("http://localhost:8080/v1"));
        assert!(!is_remote_endpoint("http://127.0.0.1:8080"));
        assert!(!is_remote_endpoint("http://[::1]:8080"));
        // 원격.
        assert!(is_remote_endpoint("https://api.openai.com/v1"));
        assert!(is_remote_endpoint("http://192.168.1.5:8080"));
        // Y-10: 접두사만 닮은 이름과 userinfo 로 가장한 주소는 원격이다. scheme 없는 로컬 주소는 로컬이다.
        assert!(is_remote_endpoint("https://127.attacker.com/v1"));
        assert!(is_remote_endpoint("https://127.0.0.1@attacker.com/v1"));
        assert!(is_remote_endpoint("https://localhost.attacker.com/v1"));
        assert!(!is_remote_endpoint("localhost:8000/v1"));
        assert!(!is_remote_endpoint("127.0.0.1:8000"));
        assert!(!is_remote_endpoint("http://LOCALHOST:8000"));
    }

    #[test]
    fn decide_vision_input_matrix() {
        // off → NoSend(off).
        assert_eq!(
            decide_vision_input(&json!("off"), "http://localhost"),
            VisionDecision::NoSend { reason: "off" }
        );
        // on → Send(로컬·원격 모두).
        assert_eq!(decide_vision_input(&json!("on"), "https://remote"), VisionDecision::Send);
        // auto + 로컬 → Send.
        assert_eq!(
            decide_vision_input(&json!("auto"), "http://localhost"),
            VisionDecision::Send
        );
        // auto + 원격 → NoSend(remote-needs-consent).
        assert_eq!(
            decide_vision_input(&json!("auto"), "https://remote"),
            VisionDecision::NoSend {
                reason: "remote-needs-consent"
            }
        );
        // 미설정(=auto) + 원격 → NoSend.
        assert_eq!(
            decide_vision_input(&json!(null), "https://remote"),
            VisionDecision::NoSend {
                reason: "remote-needs-consent"
            }
        );
    }

    #[test]
    fn should_send_images_wrapper() {
        assert!(should_send_images(&json!("on"), "https://remote"));
        assert!(!should_send_images(&json!("auto"), "https://remote"));
        assert!(should_send_images(&json!("auto"), "http://localhost"));
    }

    #[test]
    fn oauth_token_store_roundtrip() {
        let root = std::env::temp_dir().join(format!("connect-oauth-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let store = FileOAuthTokenStore::new(&root.join("token.json"));
        // 저장 전 — None.
        assert!(store.load().is_none());
        let t = OAuthTokenSet {
            access_token: "at-123".into(),
            refresh_token: Some("rt-456".into()),
            token_type: Some("Bearer".into()),
            expires_at: Some("2026-12-31".into()),
            scope: None,
        };
        store.save(&t).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.access_token, "at-123");
        assert_eq!(loaded.refresh_token, Some("rt-456".into()));
        // clear.
        store.clear();
        assert!(store.load().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn oauth_token_store_empty_access_is_none() {
        let root = std::env::temp_dir().join(format!("connect-oauth2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let path = root.join("token.json");
        std::fs::write(&path, r#"{"accessToken":""}"#).unwrap();
        let store = FileOAuthTokenStore::new(&path);
        assert!(store.load().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_plugins_collision_and_error() {
        let m1 = crate::plugin::PluginManifest {
            name: "p1".into(),
            version: "1.0.0".into(),
            description: String::new(),
            tools: vec![crate::plugin::PluginToolSpec {
                name: "tool_a".into(),
                description: "d".into(),
                permission: "read".into(),
            }],
            entry: String::new(),
            ..Default::default()
        };
        let m2 = crate::plugin::PluginManifest {
            name: "p2".into(),
            version: "1.0.0".into(),
            description: String::new(),
            tools: vec![crate::plugin::PluginToolSpec {
                name: "tool_a".into(),
                description: "d".into(),
                permission: "read".into(),
            }], // 충돌.
            entry: String::new(),
            ..Default::default()
        };
        let manifests = vec![
            ("/p1".to_string(), Ok(m1)),
            ("/p2".to_string(), Ok(m2)),
            ("/p3".to_string(), Err("parse fail".to_string())),
        ];
        let r = load_plugins(&manifests);
        assert_eq!(r.loaded.len(), 1); // p1만.
        assert!(r.diagnostics.iter().any(|d| d.contains("collision")));
        assert!(r.diagnostics.iter().any(|d| d.contains("parse fail")));
    }

    #[test]
    fn span_duration() {
        let mut s = SpanRecord::new("req", 1000);
        assert_eq!(s.duration_ms(), 0);
        s.end(1500);
        assert_eq!(s.duration_ms(), 500);
        // 역순 — saturating.
        let mut s2 = SpanRecord::new("req", 2000);
        s2.end(1000);
        assert_eq!(s2.duration_ms(), 0);
    }

    #[test]
    fn oauth_flow_authorization_url() {
        let flow = OAuthFlow::new(
            "client-123",
            "secret-456",
            "https://accounts.google.com/o/oauth2/auth",
            "https://oauth2.googleapis.com/token",
            "http://localhost:8080/callback",
            &["email", "profile"],
        );
        let url = flow.get_authorization_url();
        assert!(url.contains("client_id=client-123"));
        assert!(url.contains("redirect_uri=http://localhost:8080/callback"));
        assert!(url.contains("scope=email profile"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("state="));
    }

    /// 원본 fetcher 주입 — (url, form params, timeout) → (status, body).
    /// 요청 본문이 원본 규칙(URLSearchParams)인지를 여기서 확인한다.
    fn recording_fetcher(
        body: String,
    ) -> (
        OAuthFetcher,
        std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<(String, String)>)>>>,
    ) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let fetcher = move |url: &str, params: &[(String, String)], _t: std::time::Duration| {
            seen2.lock().unwrap_or_else(|e| e.into_inner()).push((url.to_string(), params.to_vec()));
            Ok((200, body.clone()))
        };
        (Box::new(fetcher), seen)
    }

    #[test]
    fn oauth_flow_exchange_code() {
        let flow = OAuthFlow::new(
            "client-123",
            "secret-456",
            "https://accounts.google.com/o/oauth2/auth",
            "https://oauth2.googleapis.com/token",
            "http://localhost:8080/callback",
            &["email"],
        );
        let (fetcher, seen) = recording_fetcher(
            r#"{"access_token":"tok-1","refresh_token":"tok-2","token_type":"Bearer","expires_in":3600,"scope":"email"}"#
                .to_string(),
        );
        let tokens = flow.exchange_code("auth-code-123", "verifier-xyz", &fetcher, None).unwrap();
        assert_eq!(tokens.access_token, "tok-1");
        assert_eq!(tokens.refresh_token, Some("tok-2".to_string()));
        assert_eq!(tokens.token_type, Some("Bearer".to_string()));
        assert_eq!(tokens.scope, Some("email".to_string()));
        // expires_in → expiresAt = 지금 + 초 (원본 규칙).
        assert!(tokens.expires_at.as_deref().unwrap().ends_with('Z'));
        // 요청: 원본 grant_type/code/client_id/redirect_uri/code_verifier 5종.
        let (url, params) = &seen.lock().unwrap_or_else(|e| e.into_inner())[0];
        assert_eq!(url, "https://oauth2.googleapis.com/token");
        let map: std::collections::HashMap<_, _> = params.iter().cloned().collect();
        assert_eq!(map.get("grant_type").map(String::as_str), Some("authorization_code"));
        assert_eq!(map.get("code").map(String::as_str), Some("auth-code-123"));
        assert_eq!(map.get("code_verifier").map(String::as_str), Some("verifier-xyz"));
        assert_eq!(map.get("client_id").map(String::as_str), Some("client-123"));
        assert_eq!(
            map.get("redirect_uri").map(String::as_str),
            Some("http://localhost:8080/callback")
        );
    }

    /// 원본 규칙: access_token 없으면 에러 · 실패 응답은 상태 코드만 (본문 노출은 디버그 한정).
    #[test]
    fn oauth_token_request_rules() {
        let flow = OAuthFlow::new("c", "s", "https://a.example/auth", "https://t.example/token", "http://localhost:9/callback", &[]);
        // access_token 없음.
        let (f, _) = recording_fetcher(r#"{"token_type":"Bearer"}"#.to_string());
        let err = flow.exchange_code("code", "v", &f, None).unwrap_err();
        assert_eq!(err, "OAuth token response missing access_token");
        // refresh grant 도 동일 처리.
        let (f, _) = recording_fetcher(r#"{"access_token":"a"}"#.to_string());
        let t = flow.refresh("rt", &f, None).unwrap();
        assert_eq!(t.access_token, "a");
        assert!(t.expires_at.is_none()); // expires_in 없음 → 만료 시각 없음.
        // fetch 실패 → 원본 에러 그대로.
        let failing: OAuthFetcher = Box::new(|_, _, _| Err("connection refused".to_string()));
        assert_eq!(
            flow.refresh("rt", &failing, None).unwrap_err(),
            "connection refused"
        );
        // fetch 실패가 타임아웃에서 왔으면 일반화 메시지 (원본 abort 합성).
        let timeout_fetcher: OAuthFetcher = Box::new(|_, _, _| Err("timed out".to_string()));
        assert_eq!(
            flow.refresh("rt", &timeout_fetcher, None).unwrap_err(),
            "OAuth token request aborted or timed out after 30000ms"
        );
        // 타임아웃 최소 1ms 클램프 + 자체 타임아웃 사용 확인.
        let mut f2 = OAuthFlow::new("c", "s", "https://a", "https://t", "http://localhost:9/cb", &[]);
        f2.timeout_ms = 0;
        let seen_ms: std::sync::Arc<std::sync::Mutex<u128>> =
            std::sync::Arc::new(std::sync::Mutex::new(0));
        let seen_c = seen_ms.clone();
        let f3: OAuthFetcher = Box::new(move |_, _, d| {
            *seen_c.lock().unwrap_or_else(|e| e.into_inner()) = d.as_millis();
            Ok((200, r#"{"access_token":"a"}"#.to_string()))
        });
        f2.refresh("rt", &f3, None).unwrap();
        assert_eq!(*seen_ms.lock().unwrap_or_else(|e| e.into_inner()), 1);
    }

    /// 원본 `start` — 64바이트 verifier → SHA-256 S256 challenge → URL 조립 (네트워크 없음).
    #[test]
    fn oauth_pkce_start_rules() {
        let flow = OAuthFlow::new(
            "cid",
            "sec",
            "https://auth.example/authorize",
            "https://auth.example/token",
            "http://localhost:43812/callback",
            &["openid", "email"],
        );
        let s = flow.start(Some("fixed-state"));
        // base64url 64바이트 → 86자 (패딩 없음), 32바이트 → 43자 (원본 randomUrlSafe).
        assert_eq!(s.verifier.len(), 86);
        assert_eq!(s.challenge.len(), 43);
        assert_eq!(s.state, "fixed-state");
        // challenge = base64url(sha256(verifier)) — 원본 S256.
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(s.verifier.as_bytes());
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        assert_eq!(s.challenge, URL_SAFE_NO_PAD.encode(h.finalize()));
        // URL: response_type/client_id/redirect_uri/code_challenge(+method)/state/scope.
        assert!(s.authorization_url.starts_with("https://auth.example/authorize?"));
        assert!(s.authorization_url.contains("response_type=code"));
        assert!(s.authorization_url.contains("client_id=cid"));
        assert!(s.authorization_url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A43812%2Fcallback"));
        assert!(s.authorization_url.contains(&format!("code_challenge={}", s.challenge)));
        assert!(s.authorization_url.contains("code_challenge_method=S256"));
        assert!(s.authorization_url.contains("state=fixed-state"));
        assert!(s.authorization_url.contains("scope=openid%20email"));
        // scope 없으면 파라미터 없음 (원본: 선택).
        let bare = OAuthFlow::new("cid", "sec", "https://a", "https://t", "http://localhost:9/cb", &[]);
        assert!(!bare.start(None).authorization_url.contains("scope="));
    }

    #[test]
    fn oauth_redact_and_form_rules() {
        // JSON 키 · form 키 둘 다 마스킹 (원본 redactOAuthErrorBody).
        let j = r#"{"error":"x","access_token":"SECRETVALUE","state":"ST"}"#;
        let r = redact_oauth_error_body(j);
        assert!(r.contains("\"access_token\":\"[redacted]\""), "{r}");
        assert!(r.contains("\"state\":\"[redacted]\""), "{r}");
        let f = "code=SECRETVALUE&state=ST&other=keep";
        let r = redact_oauth_error_body(f);
        assert!(r.contains("code=[redacted]"), "{r}");
        assert!(r.contains("state=[redacted]"), "{r}");
        assert!(r.contains("other=keep"), "{r}");
        // form 인코딩/디코딩 왕복 (원본 URLSearchParams).
        assert_eq!(form_encode("a b/c~d"), "a%20b%2Fc~d");
        assert_eq!(form_decode("a+b%2Fc~d"), "a b/c~d");
        assert_eq!(form_pairs("code=abc&state=x%20y"), vec![
            ("code".to_string(), "abc".to_string()),
            ("state".to_string(), "x y".to_string()),
        ]);
        // expires_in → ISO (chrono 없이 — civil days).
        assert!(iso_ahead(0).ends_with('Z'));
    }

    /// 인벤토리 기준 3단계 파이프라인 — 브라우저 열기(주입) → callback 대기(주입) →
    /// code → token 교환(주입 fetcher) → TokenStore 저장. 결정적 검증.
    #[test]
    fn oauth_flow_run_flow() {
        let root = std::env::temp_dir().join(format!("connect-oauth-flow-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let store = FileOAuthTokenStore::new(&root.join("token.json"));
        let flow = OAuthFlow::new(
            "client-123",
            "secret-456",
            "https://accounts.google.com/o/oauth2/auth",
            "https://oauth2.googleapis.com/token",
            "http://localhost:8080/callback",
            &["email"],
        );
        let (fetcher, seen) = recording_fetcher(r#"{"access_token":"tok-9","expires_in":100}"#.to_string());
        let opened: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let opened2 = opened.clone();
        let opener: BrowserOpener = Box::new(move |url: &str| {
            opened2.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_string());
            Ok(())
        });
        let callback = |f: &OAuthFlow| -> Result<String, String> {
            // 실제 로컬 서버 없이 코드만 주입 (여는 것·코드는 호출자 몫 — 원본 규칙).
            let _ = f;
            Ok("injected-code".to_string())
        };
        let tokens = flow.run_flow(&store, &opener, &callback, &fetcher).unwrap();
        assert_eq!(tokens.access_token, "tok-9");
        // 1단계: 브라우저로 연 URL 은 PKCE 세션의 URL 이어야 한다 (state·challenge 포함).
        let url = opened.lock().unwrap_or_else(|e| e.into_inner())[0].clone();
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        assert!(url.contains("response_type=code"), "{url}");
        // 3단계: exchangeCode 는 code_verifier 를 쓴다 (PKCE — start 의 verifier).
        let map: std::collections::HashMap<_, _> = seen.lock().unwrap_or_else(|e| e.into_inner())[0].1.iter().cloned().collect();
        assert_eq!(map.get("code").map(String::as_str), Some("injected-code"));
        assert_eq!(map.get("grant_type").map(String::as_str), Some("authorization_code"));
        assert!(map.get("code_verifier").map(String::as_str).unwrap().len() == 86);
        // 4단계: TokenStore 에 저장되었는지 확인.
        let loaded = store.load().unwrap();
        assert_eq!(loaded.access_token, "tok-9");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// G-23 — callback 대기 실동작: 로컬 서버에 GET 으로 code 를 넘기면 받아온다
    /// (테스트가 클라이언트 역할을 한다 — 포트 0 이 아니라 redirect_uri 포트가 필요해
    /// 동적 포트는 쓰지 않고, redirect_uri 에 고정한 포트에서 대기하게 한 뒤 접속).
    #[test]
    fn oauth_callback_server_receives_code() {
        let port = 45_831u16;
        let flow = OAuthFlow::new(
            "c",
            "s",
            "https://a.example/auth",
            "https://t.example/token",
            &format!("http://localhost:{port}/callback"),
            &["email"],
        );
        // 서버를 다른 스레드에서 기다리게 하고, 이 스레드가 브라우저 대신 접속한다.
        let handle = std::thread::spawn(move || flow.wait_for_callback(20));
        std::thread::sleep(std::time::Duration::from_millis(300));
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
        stream
            .write_all(b"GET /callback?code=abc123&state=xyz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .expect("write");
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf); // 200 응답 (브라우저가 받는 것).
        let code = handle.join().unwrap().expect("callback");
        assert_eq!(code, "abc123");
    }

    #[test]
    fn f11_oauth_callback_skips_favicon_and_verifies_state() {
        let port = 45_832u16;
        let flow = OAuthFlow::new(
            "c",
            "s",
            "https://a.example/auth",
            "https://t.example/token",
            &format!("http://localhost:{port}/callback"),
            &["email"],
        );
        let handle = std::thread::spawn(move || flow.wait_for_callback_with_state(10, Some("expected-state")));
        std::thread::sleep(std::time::Duration::from_millis(250));
        use std::io::{Read, Write};
        if let Ok(mut fav) = std::net::TcpStream::connect(format!("127.0.0.1:{port}")) {
            let _ = fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\n\r\n");
            let mut b = [0u8; 128];
            let _ = fav.read(&mut b);
        }
        let mut cb = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
        cb.write_all(b"GET /callback?code=good99&state=expected-state HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut b = [0u8; 256];
        let _ = cb.read(&mut b);
        assert_eq!(handle.join().unwrap().unwrap(), "good99");
    }

    /// G-23 — 기본 fetcher 는 실제 HTTP 이다 (네트워크 없이 결정적으로: 존재하지 않는
    /// 엔드포인트 → 에러가 아니라면, 이 테스트는 fetcher 가 요청을 낸다는 것만 본다).
    #[test]
    fn oauth_default_fetcher_is_real_http() {
        // 127.0.0.1:1 — 연결 실패가 기대값 (실제 요청을 낸다는 증거).
        let r = default_oauth_fetcher(
            "http://127.0.0.1:1/token",
            &[("grant_type".to_string(), "refresh_token".to_string())],
            std::time::Duration::from_millis(500),
        );
        assert!(r.is_err(), "실제 HTTP 요청이 아니라면: {r:?}");
    }

    #[test]
    fn span_to_otlp_json() {
        let mut span = SpanRecord::new("test-span", 1000);
        span.attributes = json!({ "key1": "value1" });
        span.end(1500);
        let otlp_json = span.to_otlp_json();
        let parsed: Value = serde_json::from_str(&otlp_json).unwrap();
        assert_eq!(parsed["name"], "test-span");
        assert_eq!(parsed["kind"], 1);
        assert_eq!(parsed["startTimeUnixNano"], "1000000000");
        assert_eq!(parsed["endTimeUnixNano"], "1500000000");
        assert!(parsed["traceId"].as_str().unwrap().len() == 32);
        assert!(parsed["spanId"].as_str().unwrap().len() == 32);
    }

    #[test]
    fn otlp_exporter_export() {
        // 전송 실패는 되돌려준다 (run 은 멈추지 않는다 — 호출자가 무시).
        let exporter = OtlpExporter::new("http://127.0.0.1:1");
        let mut span = SpanRecord::new("export-test", 2000);
        span.end(2500);
        assert!(exporter.export(&[span]).is_err());
    }

    #[test]
    fn otlp_exporter_empty_spans() {
        let exporter = OtlpExporter::new("http://localhost:4318");
        assert!(exporter.export(&[]).is_ok());
    }

    /// S-05 — 토큰 서버가 1MiB 넘게 보내면 메모리에 쌓지 않고 오류로 끊는다.
    #[test]
    fn oauth_response_over_the_limit_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            use std::io::{Read, Write};
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = vec![b'a'; 2 * 1024 * 1024];
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
            let _ = stream.write_all(&body);
        });
        let r = default_oauth_fetcher(&format!("http://127.0.0.1:{port}/token"), &[], std::time::Duration::from_secs(10));
        let _ = handle.join();
        assert_eq!(r.unwrap_err(), "token endpoint response too large");
    }

    /// G-24 (p11) — 실제 전송: 로컬 엔드포인트에 세운 서버가 요청을 실제로 받는다.
    /// (원본은 이 파일에 전송 코드가 없는 자리표시자 — 이 빌드는 실제로 보낸다.)
    #[test]
    fn otlp_exporter_actually_sends() {
        // T-01: 고정 포트는 다른 프로세스·시험과 겹쳐 가끔 실패했다 — OS 가 빈 포트를 고르게 한다.
        // 서버는 미리 묶어 두므로 아래의 기다림도 필요 없다.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            use std::io::{Read, Write};
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).expect("read request");
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}\n",
            );
            request
        });
        let exporter = OtlpExporter::new(&format!("http://127.0.0.1:{port}"));
        let mut span = SpanRecord::new("connect.runtime.run", 2000);
        span.attributes = json!({ "run_id": "abc" });
        span.end(2500);
        exporter.export(&[span]).expect("전송 성공해야 한다");
        let request = handle.join().expect("server");
        assert!(request.starts_with("POST /v1/traces HTTP/1.1"), "{request}");
        assert!(request.contains("content-type: application/json"), "{request}");
        assert!(request.contains("resourceSpans"), "{request}");
        assert!(request.contains("connect.runtime.run"), "{request}");
    }

    /// G-24 (p11) — 원본 OtelWrapper 규칙: 민감 키 필터 (8패턴, 대소문자 무시 부분일치),
    /// 3-상태 판정, 생성은 항상 / 보관만 isEnabled 게이트.
    #[test]
    fn otel_wrapper_rules() {
        // 키 필터 — 8패턴 전부 + 넓은 매치 (`file` 포함 이름도 차단 — 의도).
        assert!(!is_safe_attribute_key("prompt_text"));
        assert!(!is_safe_attribute_key("LastMessage"));
        assert!(!is_safe_attribute_key("CONTENT"));
        assert!(!is_safe_attribute_key("client_secret"));
        assert!(!is_safe_attribute_key("api_key"));
        assert!(!is_safe_attribute_key("apiKey"));
        assert!(!is_safe_attribute_key("API-KEY"));
        assert!(!is_safe_attribute_key("access_token"));
        assert!(!is_safe_attribute_key("PASSWORD"));
        assert!(!is_safe_attribute_key("files_touched"));
        assert!(is_safe_attribute_key("run_id"));
        assert!(is_safe_attribute_key("mode"));
        assert!(is_safe_attribute_key("max_iterations"));
        assert!(is_safe_attribute_key("stop_reason"));
        assert!(is_safe_attribute_key("success"));

        // 상태 판정 — disabled → missing_endpoint → configured.
        let off = json!({ "optional": { "otel": { "enabled": false } } });
        assert_eq!(otel_status(&off).state, OtelStatusState::Disabled);
        assert!(!otel_status(&off).enabled);
        let no_ep = json!({ "optional": { "otel": { "enabled": true } } });
        assert_eq!(otel_status(&no_ep).state, OtelStatusState::MissingEndpoint);
        assert!(otel_status(&no_ep).enabled);
        let on = json!({ "optional": { "otel": { "enabled": true, "endpoint": "http://localhost:4318" } } });
        // Q-43: 최상위 `otel` 로 켠 설정도 같은 판정을 받는다 (`optional.otel` 이 있으면 그쪽이 우선).
        let top = json!({ "otel": { "enabled": true, "endpoint": "http://localhost:4318" } });
        assert_eq!(otel_status(&top).state, OtelStatusState::Configured);
        let both = json!({ "optional": { "otel": { "enabled": false } }, "otel": { "enabled": true, "endpoint": "http://x" } });
        assert_eq!(otel_status(&both).state, OtelStatusState::Disabled);
        assert_eq!(otel_status(&on).state, OtelStatusState::Configured);
        assert_eq!(
            otel_status_text(&otel_status(&on)),
            "otel: configured - OpenTelemetry endpoint is configured."
        );

        // 생성은 항상, 보관만 게이트.
        let mut w = OtelWrapper::new(&off);
        let s = w.record_span("connect.runtime.run", &json!({ "run_id": "r1", "prompt_text": "x" }));
        assert_eq!(s.name, "connect.runtime.run");
        assert_eq!(s.attributes["run_id"], "r1");
        assert!(s.attributes.get("prompt_text").is_none(), "민감 키는 드롭");
        assert!(w.recorded_spans().is_empty(), "꺼짐 — 보관 안 됨");
        let mut w = OtelWrapper::new(&on);
        w.record_span("connect.runtime.run", &json!({ "run_id": "r1" }));
        assert_eq!(w.recorded_spans().len(), 1, "켜짐+엔드포인트 — 보관");
        assert!(w.is_enabled());
        assert_eq!(
            w.status(),
            "otel: configured - OpenTelemetry endpoint is configured."
        );
        // missing_endpoint 는 isEnabled false — 생성은 되지만 보관은 안 된다.
        let mut w = OtelWrapper::new(&no_ep);
        w.record_span("connect.runtime.run", &json!({ "run_id": "r1" }));
        assert!(w.recorded_spans().is_empty());
    }

    #[tokio::test]
    async fn default_otlp_post_does_not_panic_inside_tokio_runtime() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let res = default_otlp_post(
            &format!("http://127.0.0.1:{port}/v1/traces"),
            "{}",
            std::time::Duration::from_millis(200),
        );
        assert!(res.is_err());
    }

    #[test]
    fn plugin_sandbox_pipes_stdio_and_parses_jsonrpc() {
        let (cmd, args): (&str, Vec<String>) = if cfg!(windows) {
            (
                "powershell",
                vec![
                    "-NoProfile".into(),
                    "-Command".into(),
                    "$l = [Console]::In.ReadLine(); if ($l) { [Console]::Out.WriteLine($l); [Console]::Out.Flush() }".into(),
                ],
            )
        } else {
            ("head", vec!["-n".into(), "1".into()])
        };
        let mut sb = PluginSandbox::new("echo-plugin", cmd, &args).unwrap();
        let resp = sb.call("ping", &json!({ "v": 1 })).unwrap();
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["method"], "ping");
        assert_eq!(resp["params"]["v"], 1);
        sb.shutdown();
    }

    /// W-05: 비ASCII 문자가 낀 만료 시각은 패닉 없이 해석 불가(None)로 본다.
    #[test]
    fn w05_iso_secs_with_non_ascii_does_not_panic() {
        assert_eq!(parse_iso_secs("2026-12-16T1é:00:00Z"), None);
        assert_eq!(parse_iso_secs("2026-12-16T10:00:0é:00Z"), None);
        assert_eq!(parse_iso_secs("2026-12-16T10:00:00Z"), Some(1_797_415_200));
        assert!(!is_expired_oauth(Some("2026-12-16T1é:00:00Z")));
    }
}
