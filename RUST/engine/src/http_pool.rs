//! 공용 HTTP 클라이언트 풀 (plan/05 §3.2).
//!
//! `reqwest::Client` / `reqwest::blocking::Client` 는 내부적으로 `Arc` 기반 커넥션 풀과
//! TLS 루트 스토어를 보유하므로 요청마다 새로 만들면 TCP/TLS 핸드셰이크와 인증서 재로드 비용이
//! 반복된다. 프로세스 공용 풀을 `OnceLock` 으로 1회 초기화하고, 요청별 타임아웃은
//! `RequestBuilder::timeout(...)` 으로 지정한다.

use std::sync::OnceLock;
use std::time::Duration;

fn build_async_client(connect_timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .expect("shared async http client")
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
                .pool_idle_timeout(Duration::from_secs(90))
                .pool_max_idle_per_host(8)
                .tcp_keepalive(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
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

#[cfg(test)]
mod tests {
    use super::*;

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
