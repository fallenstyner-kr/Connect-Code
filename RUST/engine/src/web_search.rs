//! 웹 검색 — 원본 `src/integrations/DuckDuckGoClient.ts` 의 핵심.
//!
//! API 키 없는 기본 웹 검색 백엔드(DuckDuckGo Instant Answer API).
//! `web_search`(쿼리→결과 목록) 도구. 네트워크 실패는 graceful(에러 결과).

use serde_json::{json, Value};

use crate::integrations::SecretsLookup;

/// 기본 DuckDuckGo API URL — 원본 `DEFAULT_DUCKDUCKGO_API_URL`.
pub const DEFAULT_DUCKDUCKGO_API_URL: &str = "https://api.duckduckgo.com/";

/// 한 검색 결과 — 원본 `DuckDuckGoResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct DuckDuckGoResult {
    pub title: String,
    pub url: String,
    pub snippet: Option<String>,
}

/// 문자 수 기준으로 안전하게 잘라낸다 (UTF-8 멀티바이트 경계 패닉 방지).
fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// DuckDuckGo 클라이언트 — 원본 `DuckDuckGoClient`.
pub struct DuckDuckGoClient {
    api_url: String,
}

impl DuckDuckGoClient {
    pub fn new(api_url: Option<String>) -> Self {
        DuckDuckGoClient {
            api_url: api_url.unwrap_or_else(|| DEFAULT_DUCKDUCKGO_API_URL.to_string()),
        }
    }

    /// 검색 — `format=json&no_html=1&skip_disambig=1&no_redirect=1` GET.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<DuckDuckGoResult>, String> {
        self.search_with_client(crate::http_pool::shared_async_client(), query, limit)
            .await
    }

    /// 지정된 `reqwest::Client`(예: `shared_http_runtime_client`)로 검색한다 — 크로스-런타임 풀 오염 방지.
    pub(crate) async fn search_with_client(
        &self,
        client: &reqwest::Client,
        query: &str,
        limit: usize,
    ) -> Result<Vec<DuckDuckGoResult>, String> {
        let url = format!(
            "{}?q={}&format=json&no_html=1&skip_disambig=1&no_redirect=1",
            self.api_url,
            url_encode(query)
        );
        let resp = client
            .get(&url)
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("web search request failed: {e}"))?;
        let status = resp.status();
        // V-07: 응답 본문은 4 MiB 까지만 읽는다.
        let body = crate::http_pool::read_bounded_text(resp, 4 * 1024 * 1024)
            .await
            .map_err(|e| format!("web search read failed: {e}"))?;
        if !status.is_success() {
            let head = truncate_chars(&body, 200);
            return Err(format!("web search http {status}: {head}"));
        }
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| format!("web search json parse failed: {e}: {}", truncate_chars(&body, 200)))?;
        Ok(normalize_duckduckgo_results(&v, limit))
    }
}

/// 응답 정규화 — 원본 `normalizeDuckDuckGoResults`.
///
/// ① `AbstractURL`+`AbstractText` 최상단, ② `RelatedTopics`, ③ `Results` —
/// `flatten_topics` 로 평탄화 후 URL 중복 제거(첫 등장), `limit`(0 clamp) 자름.
pub fn normalize_duckduckgo_results(value: &Value, limit: usize) -> Vec<DuckDuckGoResult> {
    let mut out: Vec<DuckDuckGoResult> = Vec::new();
    // ① Abstract.
    if let (Some(u), Some(t)) = (value["AbstractURL"].as_str(), value["AbstractText"].as_str()) {
        if !u.is_empty() {
            out.push(DuckDuckGoResult {
                title: value["Heading"].as_str().unwrap_or("Instant Answer").to_string(),
                url: u.to_string(),
                snippet: Some(t.to_string()),
            });
        }
    }
    // ② RelatedTopics — 재귀 평탄화.
    if let Some(topics) = value["RelatedTopics"].as_array() {
        out.extend(flatten_topics(topics));
    }
    // ③ Results.
    if let Some(results) = value["Results"].as_array() {
        for r in results {
            if let (Some(u), Some(t)) = (r["URL"].as_str(), r["Text"].as_str()) {
                if !u.is_empty() {
                    out.push(DuckDuckGoResult {
                        title: r["Title"].as_str().unwrap_or("").to_string(),
                        url: u.to_string(),
                        snippet: Some(t.to_string()),
                    });
                }
            }
        }
    }
    // URL 중복 제거(첫 등장 우선).
    let mut seen = std::collections::HashSet::new();
    let dedup: Vec<DuckDuckGoResult> = out
        .into_iter()
        .filter(|r| seen.insert(r.url.clone()))
        .collect();
    dedup.into_iter().take(limit).collect()
}

/// `RelatedTopics` 평탄화 — 원본 `flattenTopics`.
///
/// 분류 헤더(자기 `FirstURL` 없음, `Topics` 있음)는 재귀, 리프(`FirstURL` 있음)만 남김.
pub fn flatten_topics(topics: &[Value]) -> Vec<DuckDuckGoResult> {
    flatten_topics_depth(topics, 0)
}

/// V-07: 중첩된 `Topics` 가 너무 깊으면(스택 보호) 그 아래는 버린다.
const MAX_TOPIC_DEPTH: usize = 16;

fn flatten_topics_depth(topics: &[Value], depth: usize) -> Vec<DuckDuckGoResult> {
    let mut out = Vec::new();
    if depth > MAX_TOPIC_DEPTH {
        return out;
    }
    for t in topics {
        if let Some(url) = t["FirstURL"].as_str() {
            if !url.is_empty() {
                out.push(DuckDuckGoResult {
                    title: t["Text"].as_str().unwrap_or("").to_string(),
                    url: url.to_string(),
                    snippet: None,
                });
            }
        } else if let Some(sub) = t["Topics"].as_array() {
            out.extend(flatten_topics_depth(sub, depth + 1));
        }
    }
    out
}

/// 웹 검색을 켰는가 — 설정이 없으면 꺼짐이다.
pub fn enabled(settings: &Value) -> bool {
    settings.pointer("/integrations/webSearch/enabled").and_then(Value::as_bool) == Some(true)
}

/// `web_search` 도구(동기 래퍼) — `execute`(sync) 에서 호출.
///
/// 공용 상주 HTTP 런타임(`http_pool::shared_http_runtime`)과 전용 클라이언트
/// (`shared_http_runtime_client`)를 사용해 단명 런타임 생성·종료로 인한 커넥션 풀 오염을 막는다.
pub fn web_search_sync(input: &Value, settings: &Value, secrets: Option<&SecretsLookup>) -> (bool, Value) {
    let query = input["query"].as_str().unwrap_or("");
    let rt = crate::http_pool::shared_http_runtime();
    let fut = run_web_search_with_client(
        crate::http_pool::shared_http_runtime_client(),
        settings,
        secrets,
        query,
    );
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|s| {
            s.spawn(|| rt.block_on(fut))
                .join()
                .unwrap_or_else(|_| (false, json!({ "error": "web_search worker thread panicked" })))
        })
    } else {
        rt.block_on(fut)
    }
}

/// 원본 `runWebSearch` — provider 분기 (duckduckgo 기본 / firecrawl). 상한은 설정 범위
/// (1..99, 기본 5) — 로더와 CLI 는 묶지 않으므로 이 줄이 실제 상한.
pub async fn run_web_search(
    settings: &Value,
    secrets: Option<&SecretsLookup>,
    query: &str,
) -> (bool, Value) {
    run_web_search_with_client(crate::http_pool::shared_async_client(), settings, secrets, query).await
}

async fn run_web_search_with_client(
    client: &reqwest::Client,
    settings: &Value,
    secrets: Option<&SecretsLookup>,
    query: &str,
) -> (bool, Value) {
    let query = query.trim();
    if query.is_empty() {
        return (false, json!({ "error": "query is required" }));
    }
    let ws = settings.get("integrations").and_then(|i| i.get("webSearch"));
    let provider = ws
        .and_then(|w| w.get("provider"))
        .and_then(|v| v.as_str())
        .unwrap_or("duckduckgo")
        .to_string();
    let max_results = ws
        .and_then(|w| w.get("maxResults"))
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .max(1)
        .min(99) as usize;
    let enabled = enabled(settings);
    let shape = |ok: bool, status: &str, degraded: bool, results: Value, message: String| {
        (
            ok,
            json!({ "provider": provider, "query": query, "status": status, "degraded": degraded, "maxResults": max_results, "results": results, "message": message }),
        )
    };
    if !enabled {
        return shape(
            false,
            "disabled",
            true,
            json!([]),
            "Web search is disabled. Set integrations.webSearch.enabled to use this tool.".into(),
        );
    }
    if provider == "firecrawl" {
        // 원본 firecrawlSearch — 이 빌드의 firecrawl_search (SafeFetch 경로·주입 fetcher 기본).
        let fetcher = std::boxed::Box::new(crate::integrations::DefaultIntegrationFetcher::new(false))
            as crate::integrations::IntegrationFetcher;
        let v = crate::integrations::firecrawl_search(settings, secrets, query, max_results, &fetcher);
        // 원본 디스패치: ok 는 호출 성공 (degraded 아님) 일 때만 true.
        let ok = !v["degraded"].as_bool().unwrap_or(true);
        return (ok, v);
    }
    // 원본 duckduckgoSearch — 결과 없음을 degraded 로 구분 (정보 없음으로 취급).
    let ddg = DuckDuckGoClient::new(None);
    match ddg.search_with_client(client, query, max_results).await {
        Ok(results) if results.is_empty() => shape(
            false,
            "duckduckgo_degraded",
            true,
            json!([]),
            "DuckDuckGo Instant Answer returned no results for this query. The Instant Answer API is optimised for direct-answer queries, not broad web search. Try a more specific query or switch to the Firecrawl provider.".into(),
        ),
        Ok(results) => shape(
            true,
            "duckduckgo_configured",
            false,
            json!(results.iter().map(|r| json!({ "title": r.title, "url": r.url, "snippet": r.snippet })).collect::<Vec<_>>()),
            format!("DuckDuckGo Instant Answer returned {} result(s).", results.len()),
        ),
        Err(e) => shape(false, "duckduckgo_degraded", true, json!([]), e),
    }
}

/// `web_search` 도구 — 쿼리→결과 목록 (설정 없음 = 원본 기본: 비활성 → disabled).
pub async fn web_search(input: &Value) -> (bool, Value) {
    run_web_search(&Value::Null, None, input["query"].as_str().unwrap_or("")).await
}

/// 쿼리 URL 인코딩(공백→`+`, 특수문자 percent-encoding).
fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 외부 URL 출처 — 원본 `src/engine/net` 의 출처 추적 핵심.
/// 검색 결과의 URL 을 스킴·호스트로 분해해 출처를 기록한다.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct UrlProvenance {
    pub url: String,
    #[serde(default)]
    pub scheme: String,
    #[serde(default)]
    pub host: String,
}

/// URL 을 스킴·호스트로 분해 — 원본 `SafeFetch` 의 출처 판정.
pub fn url_provenance(url: &str) -> UrlProvenance {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s.to_string(), r.to_string()),
        None => (String::new(), url.to_string()),
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    UrlProvenance {
        url: url.to_string(),
        scheme,
        host,
    }
}

/// 콘텐츠 체크섬 — FNV-1a 64비트(의존성 없는 무결성 지문).
/// 외부 콘텐츠가 변경됐는지 판정한다.
pub fn content_checksum(content: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h = FNV_OFFSET;
    for b in content.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::json!({
            "Heading": "Instant",
            "AbstractText": "An abstract.",
            "AbstractURL": "https://en.wikipedia.org/wiki/Instant",
            "RelatedTopics": [
                { "Text": "Header only", "Topics": [
                    { "Text": "Leaf A", "FirstURL": "https://a.example", "FirstText": "a" }
                ] },
                { "Text": "Leaf B", "FirstURL": "https://b.example", "FirstText": "b" }
            ],
            "Results": [
                { "Title": "R1", "Text": "r1", "URL": "https://r1.example" },
                { "Title": "Dup", "Text": "dup", "URL": "https://a.example" }
            ]
        })
    }

    #[test]
    fn normalize_order_and_dedupe() {
        let r = normalize_duckduckgo_results(&sample(), 10);
        // Abstract → RelatedTopics(리프) → Results.
        assert_eq!(r[0].url, "https://en.wikipedia.org/wiki/Instant");
        assert_eq!(r[1].url, "https://a.example");
        assert_eq!(r[2].url, "https://b.example");
        assert_eq!(r[3].url, "https://r1.example");
        // `a.example` 중복 제거 — 4개만.
        assert_eq!(r.len(), 4);
    }

    #[test]
    fn normalize_limit_clamp() {
        let r = normalize_duckduckgo_results(&sample(), 2);
        assert_eq!(r.len(), 2);
        // limit 0 — 빈 결과.
        assert_eq!(normalize_duckduckgo_results(&sample(), 0).len(), 0);
    }

    #[test]
    fn flatten_topics_recursive() {
        let topics = serde_json::json!([
            { "Text": "H", "Topics": [
                { "Text": "L", "FirstURL": "https://l.example" }
            ] },
            { "Text": "no url no topics" }
        ]);
        let r = flatten_topics(topics.as_array().unwrap());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].url, "https://l.example");
    }

    #[test]
    fn url_encode_basic() {
        assert_eq!(url_encode("hello world"), "hello+world");
        assert_eq!(url_encode("a b/c?d"), "a+b/c%3Fd");
        assert_eq!(url_encode("한국어"), "%ED%95%9C%EA%B5%AD%EC%96%B4");
    }

    #[test]
    fn url_provenance_splits_scheme_host() {
        let p = url_provenance("https://en.wikipedia.org/wiki/Instant?x=1");
        assert_eq!(p.scheme, "https");
        assert_eq!(p.host, "en.wikipedia.org");
        // 쿼리·경로 없이.
        let p2 = url_provenance("http://a.example");
        assert_eq!(p2.host, "a.example");
        // 스킴 없음 — host 는 경로 없이.
        let p3 = url_provenance("a.example/path");
        assert_eq!(p3.scheme, "");
        assert_eq!(p3.host, "a.example");
    }

    #[test]
    fn content_checksum_stable_and_differs() {
        // 같은 내용 — 같은 체크섬.
        assert_eq!(content_checksum("hello"), content_checksum("hello"));
        // 다른 내용 — 다른 체크섬.
        assert_ne!(content_checksum("hello"), content_checksum("world"));
        // 비어 있음 — 0 아님(오프셋).
        assert_ne!(content_checksum(""), 0);
    }

    #[tokio::test]
    async fn web_search_empty_query() {
        let (ok, v) = web_search(&json!({ "query": "  " })).await;
        assert!(!ok);
        assert!(v["error"].as_str().unwrap().contains("query"));
    }

    #[tokio::test]
    async fn web_search_sync_does_not_panic_inside_tokio_runtime() {
        let (ok_disabled, v_disabled) =
            web_search_sync(&json!({ "query": "rust tokio" }), &Value::Null, None);
        assert!(!ok_disabled);
        assert_eq!(v_disabled["status"], "disabled");

        let (ok_empty, v_empty) = web_search_sync(&json!({ "query": " " }), &Value::Null, None);
        assert!(!ok_empty);
        assert!(v_empty["error"].as_str().unwrap().contains("query"));

        // enabled + firecrawl(키 없음) 경로도 Tokio 런타임 안에서 패닉 없이 정상 오류 반환.
        let cfg_fc = json!({
            "integrations": {
                "webSearch": { "enabled": true, "provider": "firecrawl" }
            }
        });
        let (ok_fc, _) = web_search_sync(&json!({ "query": "rust" }), &cfg_fc, None);
        assert!(!ok_fc);
    }
}
