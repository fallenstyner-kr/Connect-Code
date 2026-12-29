//! 공용 HTTP 클라이언트 풀 (plan/05 §3.2).
//!
//! `reqwest::Client` / `reqwest::blocking::Client` 는 내부적으로 `Arc` 기반 커넥션 풀과
//! TLS 루트 스토어를 보유하므로 요청마다 새로 만들면 TCP/TLS 핸드셰이크와 인증서 재로드 비용이
//! 반복된다. 프로세스 공용 풀을 `OnceLock` 으로 1회 초기화하고, 요청별 타임아웃은
//! `RequestBuilder::timeout(...)` 으로 지정한다.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// 같은 서버 안의 리다이렉트(`/mcp` → `/mcp/`, http → https)는 따라가고, 다른 서버로 가는 것은 멈춘다.
/// 다른 서버로 따라가면 `x-api-key` 같은 헤더가 함께 넘어간다 (SEC-H02).
fn same_server_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        if attempt.previous().first().is_some_and(|from| stays_on_server(from, attempt.url())) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

fn stays_on_server(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    if from.host_str().is_none() || from.host_str() != to.host_str() {
        return false;
    }
    let same_port = from.scheme() == to.scheme() && from.port_or_known_default() == to.port_or_known_default();
    let to_https = from.scheme() == "http"
        && to.scheme() == "https"
        && (to.port_or_known_default() == Some(443) || from.port_or_known_default() == to.port_or_known_default());
    same_port || to_https
}

fn build_async_client(connect_timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .redirect(same_server_redirects())
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .expect("shared async http client")
}

/// 미리 연결할 주소인가 — 평문 루프백(로컬 서버·시험용 모의 서버)은 얻는 것이 없고 로그만 남긴다.
fn should_preconnect(base_url: &str) -> bool {
    let base = base_url.trim();
    let Ok(parsed) = reqwest::Url::parse(base) else { return false };
    let loopback = parsed.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("localhost") || h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    });
    match parsed.scheme() {
        "https" => true,
        "http" => !loopback,
        _ => false,
    }
}

/// 서버마다 모델의 글자를 마지막으로 받은 때. 한 번에 하나씩 답하는 서버에서 순서를 기다리는 요청이
/// "무응답"으로 끊기지 않게 한다(plan/49 M-04).
static STREAM_DATA: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

/// 같은 서버인지 가르는 이름 — `host:port`.
pub fn server_key(url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else { return url.trim().to_string() };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let host = if host == "localhost" { "127.0.0.1" } else { &host };
    format!("{host}:{}", parsed.port_or_known_default().unwrap_or(0))
}

/// 이 서버에서 모델의 글자를 받았다.
pub fn note_stream_data(server: &str) {
    let mut seen = STREAM_DATA.lock().unwrap_or_else(PoisonError::into_inner);
    match seen.get_mut(server) {
        Some(at) => *at = Instant::now(),
        None => {
            seen.insert(server.to_string(), Instant::now());
        }
    }
}

/// 이 프로세스의 어느 요청이든 이 서버에서 글자를 마지막으로 받은 때.
pub fn last_stream_data(server: &str) -> Option<Instant> {
    STREAM_DATA.lock().unwrap_or_else(PoisonError::into_inner).get(server).copied()
}

/// API 서버의 TCP·TLS 연결을 시작 때 미리 연다(plan2 P2-1). 결과는 버린다 — 실패하면 실제 요청이 새로 연결한다.
pub fn preconnect(base_url: &str) {
    if cfg!(test) || !should_preconnect(base_url) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
    let url = format!("{}/", base_url.trim().trim_end_matches('/'));
    let client = shared_async_client().clone();
    handle.spawn(async move {
        let _ = client.head(&url).timeout(std::time::Duration::from_secs(10)).send().await;
    });
}

/// 공용 비동기 HTTP 클라이언트 (`connect_timeout = 15s`, 전체 timeout 없음 — 스트리밍 안전).
/// 개별 짧은 요청은 `RequestBuilder::timeout(...)` 으로 제한한다.
pub fn shared_async_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| build_async_client(Duration::from_secs(15)))
}

/// 짧은 `connect_timeout` (`1..=5`초)이 필요한 A2A 등 호출용 공용 비동기 클라이언트.
/// 초 단위로 최대 5개의 풀을 재사용한다.
pub fn shared_async_client_connect_secs(connect_secs: u64) -> &'static reqwest::Client {
    static POOLS: [OnceLock<reqwest::Client>; 5] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let clamped = connect_secs.clamp(1, 5);
    let idx = (clamped - 1) as usize;
    POOLS[idx].get_or_init(|| build_async_client(Duration::from_secs(clamped)))
}

/// 공용 블로킹 HTTP 클라이언트 (OAuth · OTLP 등).
/// Tokio 런타임 스레드 안에서 최초 초기화돼도 패닉하지 않도록 별도 스레드에서 생성한다.
pub fn shared_blocking_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        std::thread::spawn(|| {
            reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .redirect(same_server_redirects())
                .pool_idle_timeout(Duration::from_secs(90))
                .pool_max_idle_per_host(8)
                .tcp_keepalive(Duration::from_secs(30))
                .build()
                .expect("shared blocking http client")
        })
        .join()
        .expect("shared blocking http client init thread")
    })
}

/// 리다이렉트를 따라가지 않는 공용 블로킹 HTTP 클라이언트 (SafeFetch / integrations 전용).
pub fn shared_blocking_no_redirect_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        std::thread::spawn(|| {
            reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .pool_idle_timeout(Duration::from_secs(90))
                .pool_max_idle_per_host(8)
                .tcp_keepalive(Duration::from_secs(30))
                .build()
                .expect("shared blocking no-redirect http client")
        })
        .join()
        .expect("shared blocking no-redirect http client init thread")
    })
}

/// 동기 전송(`McpHttpTransport::send`, `web_search_sync` 등)이 매 호출마다 새
/// `tokio::runtime::Runtime`을 만들지 않고 재사용할 수 있는 공용 경량 Tokio 런타임.
pub fn shared_http_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("cc-http-pool")
            .enable_all()
            .build()
            .expect("shared http runtime")
    })
}

/// [`shared_http_runtime`] 전용 비동기 HTTP 클라이언트 풀.
///
/// 서로 다른 Tokio 런타임(메인 런타임 vs `shared_http_runtime` vs 단명 테스트 런타임)이
/// 동일한 `reqwest::Client` 커넥션 풀을 공유하면 hyper 백그라운드 커넥션 드라이버가
/// 런타임 소멸과 함께 끊어져 풀 오염("dispatch task is gone")이 발생할 수 있다.
/// `shared_http_runtime()` 위에서 실행되는 호출부는 반드시 이 클라이언트를 사용한다.
pub fn shared_http_runtime_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| build_async_client(Duration::from_secs(15)))
}

/// SEC-M05: 원격 HTTP 응답 본문 읽기 시 메모리 고갈(OOM)을 막기 위한 상한 적용 텍스트 리더.
pub async fn read_bounded_text(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!(
                "HTTP response too large ({len} bytes > {max_bytes} byte limit)"
            ));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "HTTP response exceeded {max_bytes} byte limit"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 실패 응답의 본문 상한 — 사유 한 줄이면 충분하다.
pub const ERROR_BODY_MAX_BYTES: usize = 64 * 1024;
/// 서버가 돌려주는 JSON(모델 목록·메타데이터·비스트리밍 답)의 상한.
pub const JSON_BODY_MAX_BYTES: usize = 16 * 1024 * 1024;

/// `read_bounded_text` 로 읽은 본문을 JSON 으로 해석한다(X-08).
pub async fn read_bounded_json(resp: reqwest::Response, max_bytes: usize) -> Result<serde_json::Value, String> {
    let text = read_bounded_text(resp, max_bytes).await?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// X-08: 상한 안의 JSON 은 읽고, 넘는 본문과 JSON 이 아닌 본문은 오류로 돌려준다.
    #[test]
    fn x08_bounded_json_reads_small_bodies_and_refuses_oversized_ones() {
        use std::io::{Read, Write};
        fn serve(body: Vec<u8>) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut request = [0u8; 2048];
                    let _ = stream.read(&mut request);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            url
        }
        let get = |url: String, max: usize| {
            shared_http_runtime().block_on(async move {
                let resp = shared_async_client().get(&url).send().await.unwrap();
                read_bounded_json(resp, max).await
            })
        };
        assert_eq!(get(serve(br#"{"a":1}"#.to_vec()), 1024).unwrap()["a"], 1);
        let big = format!("{{\"x\":\"{}\"}}", "y".repeat(5000));
        assert!(get(serve(big.into_bytes()), 1024).unwrap_err().contains("too large"));
        assert!(get(serve(b"not json".to_vec()), 1024).is_err());
    }

    #[test]
    fn redirects_are_followed_only_within_the_same_server() {
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        for (from, to, follows) in [
            ("http://127.0.0.1:8000/mcp", "http://127.0.0.1:8000/mcp/", true),
            ("http://llm.example.com/v1", "https://llm.example.com/v1", true),
            ("http://127.0.0.1:8000/v1", "http://127.0.0.1:9000/v1", false),
            ("http://127.0.0.1:8000/v1", "https://127.0.0.1:9000/v1", false),
            ("http://llm.example.com:80/v1", "https://llm.example.com:443/v1", true),
            ("https://llm.example.com/v1", "http://llm.example.com/v1", false),
            ("https://llm.example.com/v1", "https://other.example.com/v1", false),
        ] {
            assert_eq!(stays_on_server(&url(from), &url(to)), follows, "{from} -> {to}");
        }
    }

    #[test]
    fn shared_clients_return_same_static_instance() {
        let a = shared_async_client() as *const reqwest::Client;
        let b = shared_async_client() as *const reqwest::Client;
        assert_eq!(a, b);

        let c1 = shared_async_client_connect_secs(3) as *const reqwest::Client;
        let c2 = shared_async_client_connect_secs(3) as *const reqwest::Client;
        let c5 = shared_async_client_connect_secs(5) as *const reqwest::Client;
        assert_eq!(c1, c2);
        assert_ne!(c1, c5);
    }

    #[test]
    fn shared_blocking_and_runtime_init_cleanly() {
        let b1 = shared_blocking_client() as *const reqwest::blocking::Client;
        let b2 = shared_blocking_client() as *const reqwest::blocking::Client;
        assert_eq!(b1, b2);

        let r1 = shared_http_runtime() as *const tokio::runtime::Runtime;
        let r2 = shared_http_runtime() as *const tokio::runtime::Runtime;
        assert_eq!(r1, r2);
    }
}

#[cfg(test)]
mod preconnect_tests {
    #[test]
    fn only_remote_or_tls_servers_are_warmed() {
        for skip in ["", "stub://local", "http://127.0.0.1:8000/v1", "http://localhost:11434/v1", "http://[::1]:1/v1", "ftp://x"] {
            assert!(!super::should_preconnect(skip), "{skip}");
        }
        for warm in ["https://api.anthropic.com", "https://remote.example/v1", "http://192.168.0.9:8000/v1"] {
            assert!(super::should_preconnect(warm), "{warm}");
        }
    }
}
