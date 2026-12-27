//! plan/06 §3.3(2026-12-05): MCP 연결 공유 풀 — 서브 에이전트가 호출될 때마다 같은 MCP 서버
//! 프로세스를 새로 띄우고(핸드셰이크 포함) 끝나면 바로 죽이던 것을, 같은 정의라면 재사용한다.
//!
//! - 키: 서버 이름 + 실행 내용을 바꾸는 값(전송 · 명령 · 인자 · 작업 폴더 · 정렬한 환경 변수 · 주소 ·
//!   정렬한 헤더 · 제한 시간)의 SHA-256. `allowed_tools` 같은 호출자별 필터는 키에 넣지 않는다 —
//!   필터는 호출자가 `tools_snapshot` 위에 투영한다.
//! - 참조 수(`refs`): [`McpLease`] 가 살아 있는 동안 1 이상. 0 이 되면 유휴로 들어가고,
//!   `drain_after`(기본 30초) 안에 다시 빌리면 그대로 재사용, 넘기면 종료한다.
//! - `max_idle`(기본 5분): 빌린 채 이 시간 넘게 한 번도 쓰이지 않은(`touch` 없는) 항목은 풀에서
//!   빼낸다 — 새 호출자는 새 연결을 받고, 빼낸 연결은 마지막 대여가 끝날 때 종료한다(사용 중인
//!   호출자의 연결을 강제로 끊지는 않는다).
//! - `spawn_in_flight`: 같은 키를 동시에 처음 빌리려는 호출자가 둘 이상이어도 프로세스는 하나만
//!   띄운다 — 나머지는 끝날 때까지 기다렸다가 그 결과를 함께 쓴다(실패했으면 각자 다시 시도).
//!   이 풀은 블로킹 문맥(`spawn_blocking`)에서 쓰이므로 대기는 `tokio::sync::Notify` 대신
//!   `std::sync::Condvar` 로 한다.
//! - 유휴 정리는 풀마다 하나 있는 정리 스레드가 맡는다(풀이 사라지면 함께 끝난다).

use crate::mcp::{McpClient, McpError, McpServerConfig};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// 참조 수 0 이후 이 시간 안에 다시 빌리지 않으면 종료한다.
pub const DEFAULT_DRAIN_AFTER: Duration = Duration::from_secs(30);
/// 빌린 채 이 시간 넘게 쓰이지 않으면 풀에서 빼낸다.
pub const DEFAULT_MAX_IDLE: Duration = Duration::from_secs(300);

/// 풀 키 — 서버 이름 + 실행 정의 지문.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct McpPoolKey {
    pub server_name: String,
    pub fingerprint: [u8; 32],
}

impl McpPoolKey {
    /// `extra` 는 정의 밖에서 연결의 뜻을 바꾸는 값(예: 앱이 서버를 맡는 실행이면 호스트 목록 번호)이다.
    pub fn for_config(cfg: &McpServerConfig, cwd: &Path, extra: &str) -> Self {
        use sha2::Digest;
        let sorted = |pairs: &[(String, String)]| {
            let mut lines: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
            lines.sort();
            lines.join("\u{1e}")
        };
        let parts: [String; 9] = [
            cfg.transport.clone(),
            cfg.command.clone(),
            cfg.args.join("\u{1e}"),
            cwd.display().to_string(),
            sorted(&cfg.env),
            cfg.url.clone(),
            sorted(&cfg.headers),
            cfg.request_timeout_ms.map(|ms| ms.to_string()).unwrap_or_default(),
            extra.to_string(),
        ];
        let mut hasher = sha2::Sha256::new();
        for part in &parts {
            // 길이를 앞에 붙여 경계가 섞이지 않게("a"+"bc" 와 "ab"+"c" 가 같은 지문이 되지 않게).
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part.as_bytes());
        }
        McpPoolKey { server_name: cfg.name.clone(), fingerprint: hasher.finalize().into() }
    }
}

struct PoolEntry {
    client: Arc<McpClient>,
    tools_snapshot: Arc<Vec<Value>>,
    refs: usize,
    last_used: Instant,
    /// `refs` 가 0 이 된 시각 — 다시 빌리면 `None`(드레인 취소).
    idle_since: Option<Instant>,
}

#[derive(Default)]
struct PoolState {
    entries: HashMap<McpPoolKey, PoolEntry>,
    spawn_in_flight: HashSet<McpPoolKey>,
    /// `max_idle` 로 풀에서 빼냈지만 아직 대여 중인 연결 — 마지막 대여가 끝나면 종료한다.
    retired: Vec<(Arc<McpClient>, usize)>,
    /// 통계 — 시험과 진단용.
    spawned: usize,
}

struct PoolInner {
    state: Mutex<PoolState>,
    spawn_done: Condvar,
    drain_after: Duration,
    max_idle: Duration,
    reaper_started: AtomicBool,
}

/// MCP 연결 공유 풀. 복제는 같은 풀을 가리킨다.
#[derive(Clone)]
pub struct McpTransportPool {
    inner: Arc<PoolInner>,
}

/// 빌린 연결 — 떨어뜨리면(drop) 참조 수가 줄어든다.
pub struct McpLease {
    pool: McpTransportPool,
    key: McpPoolKey,
    client: Arc<McpClient>,
    tools: Arc<Vec<Value>>,
}

impl McpLease {
    pub fn client(&self) -> &Arc<McpClient> {
        &self.client
    }

    pub fn tools(&self) -> &Arc<Vec<Value>> {
        &self.tools
    }

    pub fn key(&self) -> &McpPoolKey {
        &self.key
    }

    /// 사용 시각을 갱신한다 — `max_idle` 판정에 쓰인다.
    pub fn touch(&self) {
        let mut state = self.pool.lock();
        if let Some(entry) = state.entries.get_mut(&self.key).filter(|e| Arc::ptr_eq(&e.client, &self.client)) {
            entry.last_used = Instant::now();
        }
    }

    /// 이 연결을 지금 이 대여 하나만 쓰고 있을 때에만 진행 중 호출을 깨운다(`McpClient::abort`).
    /// stdio 전송의 `abort()`는 그 프로세스의 대기 호출 **전부**를 깨우므로, 다른 서브 에이전트가
    /// 같은 연결을 쓰고 있으면 부르지 않는다 — 풀 잠금을 쥔 채 확인 · 호출해, 그 사이 다른 대여가
    /// 끼어들 수 없다. 깨웠으면 `true`.
    pub fn abort_if_exclusive(&self) -> bool {
        let state = self.pool.lock();
        let exclusive = match state.entries.get(&self.key).filter(|e| Arc::ptr_eq(&e.client, &self.client)) {
            Some(entry) => entry.refs == 1,
            None => state.retired.iter().any(|(c, refs)| Arc::ptr_eq(c, &self.client) && *refs == 1),
        };
        // `abort()` 는 대기 중인 호출에 신호만 보낸다(쓰기·응답을 기다리지 않는다).
        if exclusive {
            self.client.abort();
        }
        exclusive
    }
}

impl Drop for McpLease {
    fn drop(&mut self) {
        let to_close = {
            let mut state = self.pool.lock();
            let now = Instant::now();
            if let Some(entry) = state.entries.get_mut(&self.key).filter(|e| Arc::ptr_eq(&e.client, &self.client)) {
                entry.refs = entry.refs.saturating_sub(1);
                entry.last_used = now;
                if entry.refs == 0 {
                    entry.idle_since = Some(now);
                }
                None
            } else if let Some(pos) = state.retired.iter().position(|(c, _)| Arc::ptr_eq(c, &self.client)) {
                let refs = &mut state.retired[pos].1;
                *refs = refs.saturating_sub(1);
                (*refs == 0).then(|| state.retired.swap_remove(pos).0)
            } else {
                None
            }
        };
        // 종료(프로세스 kill · wait)는 잠금 밖에서 — 비동기 작업 스레드에서 버려졌으면 블로킹 풀에서.
        if let Some(client) = to_close {
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => drop(runtime.spawn_blocking(move || client.shutdown())),
                Err(_) => client.shutdown(),
            }
        }
    }
}

impl Default for McpTransportPool {
    fn default() -> Self {
        Self::new(DEFAULT_DRAIN_AFTER, DEFAULT_MAX_IDLE)
    }
}

/// AG-02: 같은 서버를 다른 호출자가 띄우는 동안 기다릴 한도. 접속은 `initialize` 와 `tools/list` 두 요청이므로
/// 서버 요청 한도(없으면 30초)의 두 배에 여유를 더한다 — 고정 35초는 느린 서버의 접속보다 짧아, 둘째 에이전트가
/// MCP 없이 실행됐다.
pub fn connect_wait_limit(request_timeout_ms: Option<u64>) -> Duration {
    let request = request_timeout_ms.filter(|&ms| ms > 0).map_or(Duration::from_secs(30), Duration::from_millis);
    (request.max(Duration::from_secs(5)).saturating_mul(2) + Duration::from_secs(5)).max(Duration::from_secs(35))
}

impl McpTransportPool {
    pub fn new(drain_after: Duration, max_idle: Duration) -> Self {
        McpTransportPool {
            inner: Arc::new(PoolInner {
                state: Mutex::default(),
                spawn_done: Condvar::new(),
                drain_after,
                max_idle,
                reaper_started: AtomicBool::new(false),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `key` 의 연결을 빌린다. 풀에 살아 있는 연결이 있으면 그대로, 없으면 `connect` 로 새로 만든다
    /// (`connect` 는 `(클라이언트, tools/list 결과)` 를 돌려준다 — 핸드셰이크까지 끝낸 상태로).
    /// 같은 키를 다른 호출자가 지금 만드는 중이면 그 결과를 기다린다.
    pub fn acquire(
        &self,
        key: &McpPoolKey,
        connect: impl FnOnce() -> Result<(Arc<McpClient>, Vec<Value>), McpError>,
    ) -> Result<McpLease, McpError> {
        self.acquire_within(key, connect_wait_limit(None), &AtomicBool::new(false), connect)
    }

    /// `acquire` 에 기다리는 한도와 중지 신호를 준다.
    pub fn acquire_within(
        &self,
        key: &McpPoolKey,
        max_wait: Duration,
        stop: &AtomicBool,
        connect: impl FnOnce() -> Result<(Arc<McpClient>, Vec<Value>), McpError>,
    ) -> Result<McpLease, McpError> {
        let mut dead: Vec<Arc<McpClient>> = Vec::new();
        {
            let mut state = self.lock();
            let wait_started = Instant::now();
            loop {
                // REL-H01: `client.alive()` 호출을 풀 락 밖에서 수행해 다른 키의 풀 대여가 막히지 않게 한다.
                if let Some(candidate_client) = state.entries.get(key).map(|e| e.client.clone()) {
                    drop(state);
                    let is_alive = candidate_client.alive();
                    // 서버가 도구 목록이 바뀌었다고 알렸으면 다시 받는다 — 역시 잠금 밖에서(P2-5).
                    let relisted = if is_alive && candidate_client.take_tools_changed() {
                        candidate_client.list_changed_tools().ok()
                    } else {
                        None
                    };
                    state = self.lock();
                    if let Some(entry) = state.entries.get_mut(key) {
                        if Arc::ptr_eq(&entry.client, &candidate_client) {
                            if is_alive {
                                if let Some(tools) = relisted {
                                    entry.tools_snapshot = Arc::new(tools);
                                }
                                entry.refs += 1;
                                entry.idle_since = None;
                                entry.last_used = Instant::now();
                                let lease = McpLease {
                                    pool: self.clone(),
                                    key: key.clone(),
                                    client: entry.client.clone(),
                                    tools: entry.tools_snapshot.clone(),
                                };
                                drop(state);
                                close_all(dead);
                                return Ok(lease);
                            }
                            let entry = state.entries.remove(key).expect("entry exists");
                            if entry.refs == 0 {
                                dead.push(entry.client);
                            } else {
                                state.retired.push((entry.client, entry.refs));
                            }
                        } else {
                            continue;
                        }
                    }
                }
                if !state.spawn_in_flight.contains(key) {
                    state.spawn_in_flight.insert(key.clone());
                    break;
                }
                // REL-H02: 무한 `Condvar::wait` 대신 제한 시간 대기로 무언정지 방지. 짧게 끊어 기다리며 중지를 본다.
                let stopped = stop.load(Ordering::SeqCst);
                let Some(rem) = max_wait.checked_sub(wait_started.elapsed()).filter(|_| !stopped) else {
                    drop(state);
                    close_all(dead);
                    return Err(if stopped { McpError::Aborted } else { McpError::Timeout });
                };
                state = self
                    .inner
                    .spawn_done
                    .wait_timeout(state, rem.min(Duration::from_millis(100)))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        close_all(dead);

        // 실패 · 패닉 어느 쪽이든 `spawn_in_flight` 를 비우고 기다리는 쪽을 깨운다.
        struct InFlightGuard<'a> {
            pool: &'a McpTransportPool,
            key: &'a McpPoolKey,
        }
        impl Drop for InFlightGuard<'_> {
            fn drop(&mut self) {
                self.pool.lock().spawn_in_flight.remove(self.key);
                self.pool.inner.spawn_done.notify_all();
            }
        }
        let guard = InFlightGuard { pool: self, key };
        let (client, tools) = connect()?;
        let tools = Arc::new(tools);
        {
            let mut state = self.lock();
            state.spawned += 1;
            let now = Instant::now();
            state.entries.insert(
                key.clone(),
                PoolEntry { client: client.clone(), tools_snapshot: tools.clone(), refs: 1, last_used: now, idle_since: None },
            );
        }
        drop(guard);
        self.ensure_reaper();
        Ok(McpLease { pool: self.clone(), key: key.clone(), client, tools })
    }

    /// 만료된 항목을 정리한다(정리 스레드가 주기적으로 부른다 — 시험에서 직접 불러도 된다).
    pub fn sweep(&self) {
        let now = Instant::now();
        let mut to_close = Vec::new();
        {
            let mut state = self.lock();
            let drain_after = self.inner.drain_after;
            let max_idle = self.inner.max_idle;
            let expired: Vec<McpPoolKey> = state
                .entries
                .iter()
                .filter(|(_, e)| match e.idle_since {
                    Some(since) => now.duration_since(since) >= drain_after.min(max_idle),
                    None => now.duration_since(e.last_used) >= max_idle,
                })
                .map(|(k, _)| k.clone())
                .collect();
            for key in expired {
                let Some(entry) = state.entries.remove(&key) else { continue };
                if entry.refs == 0 {
                    to_close.push(entry.client);
                } else {
                    state.retired.push((entry.client, entry.refs));
                }
            }
        }
        close_all(to_close);
    }

    /// 풀에 있는 모든 유휴 연결을 닫는다(대여 중인 것은 대여가 끝날 때 닫힌다).
    pub fn shutdown_idle(&self) {
        let to_close: Vec<Arc<McpClient>> = {
            let mut state = self.lock();
            let keys: Vec<McpPoolKey> = state.entries.iter().filter(|(_, e)| e.refs == 0).map(|(k, _)| k.clone()).collect();
            keys.into_iter().filter_map(|k| state.entries.remove(&k)).map(|e| e.client).collect()
        };
        close_all(to_close);
    }

    /// 프로세스가 끝날 때 — 대여 중인 것까지 모두 닫는다(남기면 서버 프로세스가 고아가 된다).
    pub fn shutdown_all(&self) {
        let to_close: Vec<Arc<McpClient>> = {
            let mut state = self.lock();
            let mut all: Vec<Arc<McpClient>> = state.entries.drain().map(|(_, e)| e.client).collect();
            all.extend(state.retired.drain(..).map(|(client, _)| client));
            all
        };
        close_all(to_close);
    }

    /// 지금까지 새로 만든 연결 수(시험 · 진단용).
    pub fn spawned_count(&self) -> usize {
        self.lock().spawned
    }

    /// 풀에 남아 있는 항목 수(시험 · 진단용).
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn ensure_reaper(&self) {
        if self.inner.reaper_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak: Weak<PoolInner> = Arc::downgrade(&self.inner);
        let tick = (self.inner.drain_after.min(self.inner.max_idle) / 4)
            .clamp(Duration::from_millis(10), Duration::from_secs(5));
        let spawned = std::thread::Builder::new().name("mcp-pool-reaper".into()).spawn(move || loop {
            std::thread::sleep(tick);
            let Some(inner) = weak.upgrade() else { return };
            McpTransportPool { inner }.sweep();
        });
        if spawned.is_err() {
            // 스레드를 못 띄웠으면 다음 획득 때 다시 시도한다(정리는 그때까지 미뤄진다).
            self.inner.reaper_started.store(false, Ordering::SeqCst);
        }
    }
}

fn close_all(clients: Vec<Arc<McpClient>>) {
    for client in clients {
        client.shutdown();
    }
}

static SHARED: OnceLock<McpTransportPool> = OnceLock::new();

/// 프로세스 전체가 함께 쓰는 풀(서브 에이전트 MCP 호출용).
pub fn shared_pool() -> &'static McpTransportPool {
    SHARED.get_or_init(McpTransportPool::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::Transport;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    /// 프로세스 없이 생존 · 종료 · 중단을 세는 가짜 전송.
    #[derive(Default)]
    struct FakeTransport {
        alive: Arc<AtomicBool>,
        shutdowns: Arc<AtomicUsize>,
        aborts: Arc<AtomicUsize>,
    }

    impl Transport for FakeTransport {
        fn send(&self, _msg: &Value, _timeout: Duration) -> Result<Value, McpError> {
            Ok(json!({}))
        }
        fn shutdown(&self) {
            self.alive.store(false, Ordering::SeqCst);
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
        }
        fn alive(&self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
        fn abort(&self) {
            self.aborts.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Probe {
        alive: Arc<AtomicBool>,
        shutdowns: Arc<AtomicUsize>,
        aborts: Arc<AtomicUsize>,
    }

    fn fake_client() -> (Arc<McpClient>, Probe) {
        let t = FakeTransport::default();
        t.alive.store(true, Ordering::SeqCst);
        let probe = Probe { alive: t.alive.clone(), shutdowns: t.shutdowns.clone(), aborts: t.aborts.clone() };
        (Arc::new(McpClient::new(Box::new(t), Duration::from_secs(5))), probe)
    }

    #[test]
    fn exit_closes_leased_connections_too() {
        let pool = McpTransportPool::new(Duration::from_secs(60), Duration::from_secs(60));
        let (client, probe) = fake_client();
        let key = McpPoolKey::for_config(&cfg("a"), Path::new("."), "");
        let lease = pool.acquire(&key, || Ok((client, Vec::new()))).unwrap();
        pool.shutdown_all();
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 1);
        assert!(pool.is_empty());
        drop(lease);
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 1, "a late lease drop closes nothing twice");
    }

    struct Relisting(AtomicBool);
    impl Transport for Relisting {
        fn send(&self, _msg: &Value, _timeout: Duration) -> Result<Value, McpError> {
            Ok(json!({ "tools": [{ "name": "new" }] }))
        }
        fn shutdown(&self) {}
        fn take_tools_changed(&self) -> bool {
            self.0.swap(false, Ordering::SeqCst)
        }
    }

    #[test]
    fn a_reused_connection_picks_up_a_changed_tool_list() {
        let pool = McpTransportPool::new(Duration::from_secs(60), Duration::from_secs(60));
        let key = McpPoolKey::for_config(&cfg("a"), Path::new("."), "");
        let client = Arc::new(McpClient::new(Box::new(Relisting(AtomicBool::new(true))), Duration::from_secs(5)));
        let first = pool.acquire(&key, || Ok((client, vec![json!({ "name": "old" })]))).unwrap();
        assert_eq!(first.tools()[0]["name"], "old");
        let again = pool.acquire(&key, || unreachable!("the pooled connection is reused")).unwrap();
        assert_eq!(again.tools()[0]["name"], "new");
    }

    fn cfg(name: &str) -> McpServerConfig {
        McpServerConfig { name: name.into(), command: "node".into(), args: vec!["server.js".into()], ..Default::default() }
    }

    fn tools() -> Vec<Value> {
        vec![json!({ "name": "echo" })]
    }

    #[test]
    fn r16_the_key_follows_the_expanded_value_of_an_environment_variable() {
        // plan/43 R-16: 원문(`${VAR}`)으로 지문을 만들면 변수 값이 바뀌어도 같은 키라 옛 연결을 다시 썼다.
        let ws = Path::new("/ws");
        let mut c = cfg("fs");
        c.env = vec![("TOKEN".into(), "${R16_POOL_VAR}".into())];
        std::env::set_var("R16_POOL_VAR", "one");
        let first = McpPoolKey::for_config(&crate::mcp::expand_server_placeholders(&c, ws), ws, "");
        std::env::set_var("R16_POOL_VAR", "two");
        let second = McpPoolKey::for_config(&crate::mcp::expand_server_placeholders(&c, ws), ws, "");
        std::env::remove_var("R16_POOL_VAR");
        assert_ne!(first, second);
    }

    #[test]
    fn the_key_ignores_env_and_header_order_but_changes_with_anything_that_changes_the_launch() {
        let ws = Path::new("/ws");
        let mut a = cfg("fs");
        a.env = vec![("A".into(), "1".into()), ("B".into(), "2".into())];
        let mut b = a.clone();
        b.env.reverse();
        assert_eq!(McpPoolKey::for_config(&a, ws, ""), McpPoolKey::for_config(&b, ws, ""));
        let mut c = a.clone();
        c.args.push("--verbose".into());
        assert_ne!(McpPoolKey::for_config(&a, ws, ""), McpPoolKey::for_config(&c, ws, ""));
        assert_ne!(McpPoolKey::for_config(&a, ws, ""), McpPoolKey::for_config(&a, Path::new("/other"), ""));
        assert_ne!(McpPoolKey::for_config(&a, ws, "rev1"), McpPoolKey::for_config(&a, ws, "rev2"));
        let mut d = a.clone();
        d.request_timeout_ms = Some(1000);
        assert_ne!(McpPoolKey::for_config(&a, ws, ""), McpPoolKey::for_config(&d, ws, ""));
        // 인자 경계가 섞여도 같은 지문이 되지 않는다.
        let mut e1 = cfg("fs");
        e1.args = vec!["ab".into(), "c".into()];
        let mut e2 = cfg("fs");
        e2.args = vec!["a".into(), "bc".into()];
        assert_ne!(McpPoolKey::for_config(&e1, ws, ""), McpPoolKey::for_config(&e2, ws, ""));
    }

    #[test]
    fn five_sequential_acquisitions_spawn_once_and_reuse_four_times() {
        // plan/06 §4-3: 같은 서버를 쓰는 서브 에이전트 5회 연속 호출 → 프로세스 1회 + 재사용 4회.
        let pool = McpTransportPool::new(Duration::from_secs(30), Duration::from_secs(300));
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let connects = AtomicUsize::new(0);
        let mut first: Option<Arc<McpClient>> = None;
        for _ in 0..5 {
            let lease = pool
                .acquire(&key, || {
                    connects.fetch_add(1, Ordering::SeqCst);
                    let (c, _) = fake_client();
                    Ok((c, tools()))
                })
                .unwrap();
            assert_eq!(lease.tools().len(), 1);
            match &first {
                None => first = Some(lease.client().clone()),
                Some(f) => assert!(Arc::ptr_eq(f, lease.client()), "must reuse the pooled client"),
            }
        }
        assert_eq!(connects.load(Ordering::SeqCst), 1);
        assert_eq!(pool.spawned_count(), 1);
    }

    #[test]
    fn concurrent_first_acquisitions_of_the_same_key_spawn_only_once() {
        let pool = McpTransportPool::new(Duration::from_secs(30), Duration::from_secs(300));
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let connects = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(std::sync::Barrier::new(6));
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let (pool, key, connects, barrier) = (pool.clone(), key.clone(), connects.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let lease = pool
                        .acquire(&key, || {
                            connects.fetch_add(1, Ordering::SeqCst);
                            // 핸드셰이크가 걸리는 동안 다른 호출자들이 몰려온다.
                            std::thread::sleep(Duration::from_millis(150));
                            let (c, _) = fake_client();
                            Ok((c, tools()))
                        })
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                    Arc::as_ptr(lease.client()) as usize
                })
            })
            .collect();
        let ptrs: HashSet<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(connects.load(Ordering::SeqCst), 1, "spawn_in_flight must dedupe concurrent spawns");
        assert_eq!(ptrs.len(), 1, "everyone must share the one client");
    }

    #[test]
    fn ag02_a_waiter_follows_the_given_limit_and_stops_on_request() {
        assert!(connect_wait_limit(None) >= Duration::from_secs(65));
        assert!(connect_wait_limit(Some(120_000)) >= Duration::from_secs(240));
        assert!(connect_wait_limit(Some(1_000)) >= Duration::from_secs(35));

        let pool = McpTransportPool::default();
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let connecting = Arc::new(AtomicBool::new(false));
        let owner = {
            let (pool, key, connecting) = (pool.clone(), key.clone(), connecting.clone());
            std::thread::spawn(move || {
                let lease = pool.acquire(&key, || {
                    connecting.store(true, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(700));
                    Ok((fake_client().0, tools()))
                });
                drop(lease.unwrap());
            })
        };
        while !connecting.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        let timed_out = pool.acquire_within(&key, Duration::from_millis(100), &go, || panic!("waits"));
        assert!(matches!(timed_out, Err(McpError::Timeout)));
        let aborted = pool.acquire_within(&key, Duration::from_secs(30), &stop, || panic!("waits"));
        assert!(matches!(aborted, Err(McpError::Aborted)));
        let lease = pool.acquire_within(&key, Duration::from_secs(30), &go, || panic!("reuses")).unwrap();
        assert_eq!(lease.tools().len(), 1);
        owner.join().unwrap();
    }

    #[test]
    fn a_failed_spawn_releases_waiters_and_the_next_caller_retries() {
        let pool = McpTransportPool::default();
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let err = pool.acquire(&key, || Err(McpError::Protocol("boom".into()))).err().unwrap();
        assert!(err.msg().contains("boom"));
        assert!(pool.is_empty());
        let lease = pool.acquire(&key, || Ok((fake_client().0, tools()))).unwrap();
        assert_eq!(lease.tools().len(), 1);
    }

    #[test]
    fn an_idle_entry_is_drained_after_the_drain_window_but_reacquiring_cancels_the_drain() {
        let pool = McpTransportPool::new(Duration::from_millis(120), Duration::from_secs(300));
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let (client, probe) = fake_client();
        let mut slot = Some(client);
        drop(pool.acquire(&key, || Ok((slot.take().unwrap(), tools()))).unwrap());
        // 드레인 창 안에 다시 빌리면 그대로 재사용 — 종료되지 않는다.
        std::thread::sleep(Duration::from_millis(40));
        let again = pool.acquire(&key, || panic!("must not respawn inside the drain window")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        pool.sweep();
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 0, "a leased client must never be drained");
        drop(again);
        // 정리 스레드(틱 = 30ms)가 드레인 창이 지난 뒤 닫는다.
        let started = Instant::now();
        while probe.shutdowns.load(Ordering::SeqCst) == 0 && started.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 1);
        assert!(pool.is_empty());
        assert!(!probe.alive.load(Ordering::SeqCst));
    }

    #[test]
    fn a_dead_pooled_client_is_replaced_instead_of_reused() {
        let pool = McpTransportPool::default();
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let (client, probe) = fake_client();
        let mut slot = Some(client);
        drop(pool.acquire(&key, || Ok((slot.take().unwrap(), tools()))).unwrap());
        probe.alive.store(false, Ordering::SeqCst); // 서버 프로세스가 스스로 끝났다.
        let fresh = pool.acquire(&key, || Ok((fake_client().0, tools()))).unwrap();
        assert!(fresh.client().alive());
        assert_eq!(pool.spawned_count(), 2);
    }

    #[test]
    fn an_entry_leased_but_unused_past_max_idle_is_retired_and_closed_when_its_last_lease_ends() {
        let pool = McpTransportPool::new(Duration::from_secs(30), Duration::from_millis(80));
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let (client, probe) = fake_client();
        let mut slot = Some(client);
        let stuck = pool.acquire(&key, || Ok((slot.take().unwrap(), tools()))).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        pool.sweep();
        // 빌린 쪽의 연결은 끊지 않는다 — 다만 새 호출자는 새 연결을 받는다.
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 0);
        let fresh = pool.acquire(&key, || Ok((fake_client().0, tools()))).unwrap();
        assert!(!Arc::ptr_eq(stuck.client(), fresh.client()));
        drop(stuck);
        assert_eq!(probe.shutdowns.load(Ordering::SeqCst), 1, "the retired client closes with its last lease");
    }

    #[test]
    fn abort_only_reaches_the_client_when_this_lease_is_its_only_user() {
        let pool = McpTransportPool::default();
        let key = McpPoolKey::for_config(&cfg("fs"), Path::new("/ws"), "");
        let (client, probe) = fake_client();
        let mut slot = Some(client);
        let a = pool.acquire(&key, || Ok((slot.take().unwrap(), tools()))).unwrap();
        let b = pool.acquire(&key, || panic!("reuse")).unwrap();
        assert!(!a.abort_if_exclusive(), "another sub-agent shares this process");
        assert_eq!(probe.aborts.load(Ordering::SeqCst), 0);
        drop(b);
        assert!(a.abort_if_exclusive());
        assert_eq!(probe.aborts.load(Ordering::SeqCst), 1);
    }
}
