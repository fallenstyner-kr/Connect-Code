//! 필요할 때 켜고 다 쓰면 끄는 모델 서버.
//!
//! 하위 에이전트의 서버 설정에 실행 파일을 적어 두면(`AgentServerConfig::launch`) 위임이 시작될 때 그 서버를 켜고,
//! 같은 서버를 쓰는 위임이 모두 끝나 유휴 시간이 지나면 끈다.
//!
//! 규칙:
//! - **우리가 켠 것만 끈다.** 포트가 이미 열려 있으면 사용자가 켠 서버로 보고 그대로 쓴다.
//! - 이 PC 의 주소(loopback)에만 켠다. 실행 내용은 처음 한 번 승인을 받는다(`ExecKind::ModelServer`).
//! - 켜지는 시간은 응답 대기 한도에 넣지 않는다(`startup_timeout_sec` 로 따로 잰다).
//! - 같은 포트를 다른 모델이 쓰는 동안에는 기다렸다가 바꿔 켠다.
//! - 엔진이 갑자기 죽어도 서버가 남지 않는다(Windows 작업 객체). 다른 OS 는 정상 종료 때만 정리한다.
//! - 다른 Connect Code 프로세스가 같은 포트의 서버를 쓰는 동안에는 끄지 않는다(공유 파일 잠금).
//! - 다른 Connect Code 가 같은 포트에 **다른 모델**을 켜 두었으면 그 모델에 보내지 않고 차례를 기다린다.

use crate::agent_manager::AgentServerConfig;
use crate::exec_trust::{ExecItem, ExecKind};
use crate::i18n::tr;
use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const DEFAULT_IDLE_SEC: u64 = 60;
const MAX_IDLE_SEC: u64 = 86_400;
const DEFAULT_STARTUP_TIMEOUT_SEC: u64 = 180;
const MAX_STARTUP_TIMEOUT_SEC: u64 = 1_800;
/// 열린 loopback 포트는 바로 붙는다. Windows 는 닫힌 포트의 거절을 2초쯤 늦게 알려 주므로 짧게 끊는다.
const CONNECT_WAIT: Duration = Duration::from_millis(700);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(200);
/// 같은 포트의 다른 모델이 비기를 기다리는 한도 — 비지 않으면 끝없이 기다리지 않고 알린다.
const TURN_WAIT: Duration = Duration::from_secs(1_800);

/// 하위 에이전트 서버를 필요할 때 켜기 위한 설정.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ModelServerLaunch {
    pub enabled: bool,
    /// 서버 실행 파일의 전체 경로(.exe · .bat · 실행 파일).
    pub program: String,
    /// 실행 인자 — 공백으로 나누고 `"…"` 로 묶는다. `{port}` 는 Base URL 의 포트로 바뀐다.
    pub args: String,
    /// 추가 환경 변수 — 한 줄에 하나씩 `이름=값`.
    pub env: String,
    /// 마지막 사용이 끝나고 이만큼(초) 지나면 끈다. 0 이면 바로 끈다.
    #[serde(alias = "idleSec")]
    pub idle_sec: u64,
    /// 켜고 나서 응답할 때까지 기다리는 한도(초).
    #[serde(alias = "startupTimeoutSec")]
    pub startup_timeout_sec: u64,
}

impl Default for ModelServerLaunch {
    fn default() -> Self {
        ModelServerLaunch {
            enabled: false,
            program: String::new(),
            args: String::new(),
            env: String::new(),
            idle_sec: DEFAULT_IDLE_SEC,
            startup_timeout_sec: DEFAULT_STARTUP_TIMEOUT_SEC,
        }
    }
}

impl ModelServerLaunch {
    pub fn is_default(&self) -> bool {
        *self == ModelServerLaunch::default()
    }
}

/// 검사를 마친 실행 내용.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    program: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// `http://127.0.0.1:8018`
    origin: String,
    base_url: String,
    /// 접속해 볼 주소들(`localhost` 는 IPv4 · IPv6 둘 다).
    hosts: Vec<std::net::IpAddr>,
    port: u16,
    idle: Duration,
    startup: Duration,
    /// 같은 포트의 다른 모델이 비기를 기다리는 한도.
    turn: Duration,
}

/// 이 서버 설정이 "필요할 때 켜기" 면 실행 내용, 아니면 `None`. 설정이 잘못됐으면 사유.
pub fn launch_spec(server: &AgentServerConfig) -> Option<Result<LaunchSpec, String>> {
    // 메인 서버를 따르는 에이전트는 자기 서버를 쓰지 않는다 — 이미지 서버만 예외다(`adopt_main_server`).
    let own_server = !server.inherit_main || server.provider_type == crate::sub_agent_image::PROVIDER;
    (server.launch.enabled && own_server && !server.base_url.trim().starts_with("stub://")).then(|| build_spec(server))
}

fn build_spec(server: &AgentServerConfig) -> Result<LaunchSpec, String> {
    let launch = &server.launch;
    let base_url = server.base_url.trim().trim_end_matches('/').to_string();
    let bad_address = || {
        tr(
            &format!("필요할 때 켜는 서버의 Base URL 은 이 PC 의 http 주소여야 합니다(예: http://127.0.0.1:8018/v1) — '{base_url}'"),
            &format!("A server started on demand needs an http Base URL on this PC (for example http://127.0.0.1:8018/v1) — '{base_url}'"),
        )
    };
    let url = reqwest::Url::parse(&base_url).map_err(|_| bad_address())?;
    let host = url.host_str().unwrap_or("").to_string();
    let port = url.port().ok_or_else(bad_address)?;
    if url.scheme() != "http" || !crate::p10_tools::is_loopback_address(&host) {
        return Err(bad_address());
    }
    let hosts = match host.trim_start_matches('[').trim_end_matches(']').parse() {
        Ok(ip) => vec![ip],
        Err(_) => vec![std::net::Ipv4Addr::LOCALHOST.into(), std::net::Ipv6Addr::LOCALHOST.into()],
    };
    let program = PathBuf::from(launch.program.trim().trim_matches('"'));
    if !program.is_absolute() {
        return Err(tr("서버 실행 파일은 전체 경로로 적어야 합니다.", "The server program must be a full path."));
    }
    if !program.is_file() {
        return Err(tr(
            &format!("서버 실행 파일이 없습니다: {}", program.display()),
            &format!("The server program does not exist: {}", program.display()),
        ));
    }
    let args = split_args(&launch.args)?.into_iter().map(|a| a.replace("{port}", &port.to_string())).collect();
    Ok(LaunchSpec {
        program,
        args,
        env: parse_env(&launch.env)?,
        origin: format!("http://{host}:{port}"),
        base_url,
        hosts,
        port,
        idle: Duration::from_secs(launch.idle_sec.min(MAX_IDLE_SEC)),
        startup: Duration::from_secs(launch.startup_timeout_sec.clamp(5, MAX_STARTUP_TIMEOUT_SEC)),
        turn: TURN_WAIT,
    })
}

/// 공백 · 줄바꿈으로 나눈다. `"…"` 는 한 덩어리이고, 역슬래시는 Windows 경로라 글자 그대로 둔다.
fn split_args(text: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if std::mem::take(&mut started) {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return Err(tr("서버 실행 인자의 따옴표가 닫히지 않았습니다.", "A quote in the server arguments is not closed."));
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

fn parse_env(text: &str) -> Result<Vec<(String, String)>, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| match line.split_once('=') {
            Some((name, value)) if !name.trim().is_empty() => Ok((name.trim().to_string(), value.trim().to_string())),
            // 값이 비밀일 수 있으니 줄 전체를 보이지 않는다.
            _ => Err(tr("서버 환경 변수는 한 줄에 하나씩 이름=값 으로 적어야 합니다.", "Server environment variables must be NAME=value, one per line.")),
        })
        .collect()
}

/// 키 · 토큰을 받는 인자의 값은 가린다(카드 · 승인 기록에 남는다).
fn masked_args(args: &[String]) -> Vec<String> {
    let secret = |flag: &str| {
        let f = flag.to_ascii_lowercase();
        f.starts_with('-') && !f.ends_with("-file") && ["key", "token", "secret", "password"].iter().any(|w| f.split(['-', '_']).any(|part| part == *w))
    };
    let mut hide_next = false;
    args.iter()
        .map(|arg| {
            if std::mem::take(&mut hide_next) {
                return "***".to_string();
            }
            match arg.split_once('=') {
                Some((flag, _)) if secret(flag) => format!("{flag}=***"),
                _ => {
                    hide_next = secret(arg);
                    arg.clone()
                }
            }
        })
        .collect()
}

impl LaunchSpec {
    fn address(&self) -> &str {
        self.origin.trim_start_matches("http://")
    }

    /// 승인 대상 — 실행 파일 · 인자 · 환경 변수 · 주소가 바뀌면 다시 묻는다.
    pub fn exec_item(&self) -> ExecItem {
        let program = self.program.to_string_lossy();
        let mut detail = std::iter::once(program.to_string()).chain(masked_args(&self.args)).collect::<Vec<_>>().join(" ");
        if !self.env.is_empty() {
            let names: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
            detail.push_str(&format!("  [env: {}]", names.join(", ")));
        }
        let mut parts: Vec<&str> = vec![&program, &self.origin];
        parts.extend(self.args.iter().map(String::as_str));
        // 인자와 환경 변수의 경계 — 하나를 다른 쪽으로 옮겨도 같은 지문이 되지 않게.
        parts.push("\0env");
        for (name, value) in &self.env {
            parts.extend([name.as_str(), value.as_str()]);
        }
        ExecItem::new(ExecKind::ModelServer, self.address(), &detail, "agents_config.json", &parts)
    }

    /// 연결 테스트는 호스트가 60초에 끊는다 — 그 안에 답이 나오게 기다림을 줄인다.
    pub fn with_startup_at_most(mut self, limit: Duration) -> Self {
        self.startup = self.startup.min(limit);
        self.turn = self.turn.min(limit);
        self
    }
}

/// 승인은 작업 폴더가 아니라 프로그램 전체에 한 번이다 — 에이전트 설정이 공용 파일 하나이기 때문이다.
pub fn trust_scope() -> PathBuf {
    crate::session::data_root()
}

/// 이 설정에서 켤 수 있는 서버들의 승인 항목(중복 없이). 잘못된 설정은 부를 때 사유를 알린다.
pub fn exec_items(cfg: &crate::agent_manager::AgentsConfig) -> Vec<ExecItem> {
    let mut items: Vec<ExecItem> = Vec::new();
    if !cfg.enabled {
        return items;
    }
    for sub in &cfg.sub_agents {
        if sub.execution_mode == crate::agent_manager::ExecutionMode::Disabled || sub.a2a.transport.eq_ignore_ascii_case("a2a_remote") {
            continue;
        }
        if let Some(Ok(spec)) = launch_spec(&sub.server) {
            let item = spec.exec_item();
            if items.iter().all(|i| i.fingerprint != item.fingerprint) {
                items.push(item);
            }
        }
    }
    items
}

// ================================================================ 프로세스

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 우리가 켠 서버 하나.
struct ServerProcess {
    child: Mutex<Child>,
    #[cfg(windows)]
    job: crate::tools::ChildJobGuard,
    fingerprint: String,
    log: PathBuf,
    /// 이 포트의 서버를 우리가 켰다는 표시([`claim_port`]) — 서버가 끝나면 놓는다.
    owner: Mutex<Option<File>>,
}

impl ServerProcess {
    fn spawn(spec: &LaunchSpec) -> Result<ServerProcess, String> {
        let failed = |why: String| {
            tr(
                &format!("모델 서버를 켜지 못했습니다 ({}): {why}", spec.program.display()),
                &format!("Could not start the model server ({}): {why}", spec.program.display()),
            )
        };
        let dir = crate::exec_log::resolve_logs_dir(&trust_scope());
        std::fs::create_dir_all(&dir).map_err(|e| failed(e.to_string()))?;
        // 서버마다 파일 하나 — 켤 때마다 새로 쓴다.
        let log = dir.join(format!("model-server-{}.log", spec.port));
        let out = File::create(&log).map_err(|e| failed(e.to_string()))?;
        let err = out.try_clone().map_err(|e| failed(e.to_string()))?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).stdin(Stdio::null()).stdout(out).stderr(err);
        if let Some(home) = spec.program.parent() {
            cmd.current_dir(home);
        }
        for (name, value) in &spec.env {
            cmd.env(name, value);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut child = cmd.spawn().map_err(|e| failed(e.to_string()))?;
        #[cfg(windows)]
        let job = match crate::tools::ChildJobGuard::attach(&child) {
            Some(job) => job,
            None => {
                // 묶지 못하면 엔진이 죽을 때 서버가 남는다 — 켜지 않는다.
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(tr("프로세스를 관리 대상으로 묶지 못했습니다", "the process could not be put under control")));
            }
        };
        Ok(ServerProcess {
            child: Mutex::new(child),
            #[cfg(windows)]
            job,
            fingerprint: spec.exec_item().fingerprint,
            log,
            owner: Mutex::new(None),
        })
    }

    /// 실행기(.bat 등)가 먼저 끝나고 서버만 남는 경우도 살아 있는 것으로 본다.
    fn alive(&self) -> bool {
        let running = matches!(locked(&self.child).try_wait(), Ok(None));
        #[cfg(windows)]
        let running = running || self.job.active_processes() > 0;
        running
    }

    /// 자식까지 끝내고 끝난 것을 확인한다(막히는 호출).
    fn stop(&self) {
        let mut child = locked(&self.child);
        #[cfg(windows)]
        self.job.terminate();
        #[cfg(unix)]
        {
            let group = format!("-{}", child.id());
            let signal = |sig: &str| {
                let _ = Command::new("kill").args([sig, "--", &group]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            };
            signal("-TERM");
            let deadline = Instant::now() + Duration::from_secs(5);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            signal("-KILL");
        }
        let _ = child.kill();
        let _ = child.wait();
        self.release_port();
    }

    /// 끝난 서버의 표를 아직 쥔 곳이 있어도 포트는 다음 서버에게 내준다.
    fn release_port(&self) {
        locked(&self.owner).take();
    }

    /// 서버가 남긴 마지막 몇 줄 — 왜 켜지지 않았는지 알리는 데 쓴다.
    fn last_words(&self) -> String {
        let raw = std::fs::read(&self.log).unwrap_or_default();
        let text = String::from_utf8_lossy(&raw[raw.len().saturating_sub(4096)..]).into_owned();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        crate::exec_log::redact_secrets(&lines[lines.len().saturating_sub(4)..].join(" / ")).chars().take(600).collect()
    }
}

/// 포트 하나 — 켜기 · 끄기 · 바꾸기는 `running` 잠금 안에서만 한다.
#[derive(Default)]
struct Slot {
    port: u16,
    running: Arc<tokio::sync::Mutex<Option<Arc<ServerProcess>>>>,
    active: AtomicUsize,
    /// 빌려 갈 때마다 오른다 — 그 사이 다시 쓰인 서버를 예전 예약이 끄지 않게.
    epoch: AtomicU64,
}

fn slots() -> MutexGuard<'static, HashMap<u16, Arc<Slot>>> {
    static SLOTS: OnceLock<Mutex<HashMap<u16, Arc<Slot>>>> = OnceLock::new();
    locked(SLOTS.get_or_init(Default::default))
}

fn slot(port: u16) -> Arc<Slot> {
    slots().entry(port).or_insert_with(|| Arc::new(Slot { port, ..Slot::default() })).clone()
}

// ================================================================ 프로세스 사이의 공유 잠금

fn lock_dir() -> PathBuf {
    trust_scope().join("model-servers")
}

fn lock_file(port: u16, kind: &str) -> std::io::Result<File> {
    let dir = lock_dir();
    std::fs::create_dir_all(&dir)?;
    File::options().create(true).truncate(false).read(true).write(true).open(dir.join(format!("{port}.{kind}")))
}

/// "이 포트의 서버를 쓰는 중" 표시. 파일을 닫으면(프로세스가 죽어도) 풀린다. 잠글 수 없는 파일 시스템이면 표시 없이 쓴다.
async fn share(port: u16) -> Option<File> {
    let file = lock_file(port, "lock").ok()?;
    // 배타 잠금은 서버를 끄는 잠깐만 잡힌다.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match file.try_lock_shared() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(_) => return None,
        }
    }
}

enum Alone {
    /// 끄는 동안 다른 프로세스가 붙지 못하게 쥐고 있는다.
    Yes(#[allow(dead_code)] Option<File>),
    No,
}

fn no_other_process(port: u16) -> Alone {
    let Ok(file) = lock_file(port, "lock") else { return Alone::Yes(None) };
    match file.try_lock() {
        Ok(()) => Alone::Yes(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Alone::No,
        Err(_) => Alone::Yes(None),
    }
}

enum PortOwner {
    /// 이 포트에 서버를 켠 Connect Code 가 없다 — 이제 우리 차례다(잠글 수 없는 파일 시스템이면 표시 없이).
    Ours(Option<File>),
    /// 다른 Connect Code 가 켠 서버가 있다. 사용자가 켠 서버는 이 표시가 없다.
    Theirs { same_model: bool },
}

/// 서버를 켜는 쪽이 그 서버가 도는 동안 쥐는 잠금. 프로세스가 죽으면 풀린다.
/// 어떤 모델인지는 옆 파일에 지문으로 적는다 — 잠근 파일은 Windows 에서 다른 프로세스가 읽지 못한다.
fn claim_port(port: u16, fingerprint: &str) -> PortOwner {
    let Ok(file) = lock_file(port, "owner") else { return PortOwner::Ours(None) };
    let model = lock_dir().join(format!("{port}.model"));
    match file.try_lock() {
        Ok(()) => {
            let _ = std::fs::write(&model, fingerprint);
            PortOwner::Ours(Some(file))
        }
        Err(std::fs::TryLockError::WouldBlock) => PortOwner::Theirs { same_model: std::fs::read_to_string(&model).is_ok_and(|m| m == fingerprint) },
        Err(_) => PortOwner::Ours(None),
    }
}

// ================================================================ 빌리기

/// 서버를 쓰는 동안 쥐고 있는 표. 마지막 표가 사라지면 유휴 시간 뒤에 서버를 끈다.
pub struct Lease {
    slot: Arc<Slot>,
    /// `None` 이면 다른 곳에서 켠 서버다 — 끄지 않는다.
    process: Option<Arc<ServerProcess>>,
    idle: Duration,
    share: Option<File>,
}

impl Lease {
    fn new(slot: &Arc<Slot>, process: Option<Arc<ServerProcess>>, idle: Duration, share: Option<File>) -> Lease {
        if process.is_some() {
            slot.active.fetch_add(1, Ordering::SeqCst);
            slot.epoch.fetch_add(1, Ordering::SeqCst);
        }
        Lease { slot: slot.clone(), process, idle, share }
    }

    /// 우리가 켠 서버인가.
    pub fn started_here(&self) -> bool {
        self.process.is_some()
    }

    /// 우리가 켠 그 서버가 아직 돌고 있는가. 아니면 새 표를 기다리기 전에 놓아야 한다 — 쥔 채 기다리면 자기 자리가 비기를
    /// 끝없이 기다린다.
    pub fn still_running(&self) -> bool {
        self.process.as_ref().is_some_and(|p| p.alive())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.share.take());
        if self.process.is_none() || self.slot.active.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        let (slot, idle, epoch) = (self.slot.clone(), self.idle, self.slot.epoch.load(Ordering::SeqCst));
        // 스레드를 못 띄우면 서버는 엔진이 끝날 때 정리된다.
        let _ = std::thread::Builder::new().name("model-server-idle".into()).spawn(move || stop_when_idle(&slot, idle, epoch));
    }
}

fn stop_when_idle(slot: &Slot, idle: Duration, epoch: u64) {
    let mut wait = idle;
    loop {
        std::thread::sleep(wait);
        let mut running = slot.running.blocking_lock();
        if slot.active.load(Ordering::SeqCst) > 0 || slot.epoch.load(Ordering::SeqCst) != epoch || running.is_none() {
            return;
        }
        if let Alone::Yes(_hold) = no_other_process(slot.port) {
            if let Some(process) = running.take() {
                process.stop();
            }
            return;
        }
        // 다른 Connect Code 창이 쓰는 중이다 — 끝나면 끈다.
        wait = idle.max(Duration::from_secs(2));
    }
}

/// 엔진이 끝날 때 — 우리가 켠 서버를 모두 끈다.
pub fn shutdown_all() {
    let all: Vec<Arc<Slot>> = slots().values().cloned().collect();
    let deadline = Instant::now() + Duration::from_secs(2);
    for slot in all {
        loop {
            if let Ok(mut running) = slot.running.try_lock() {
                if let Some(process) = running.take() {
                    process.stop();
                }
                break;
            }
            if Instant::now() >= deadline {
                break; // 작업 객체가 마저 정리한다.
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// 서버를 쓸 수 있게 만들고 표를 돌려준다. 꺼져 있으면 켜고 응답할 때까지 기다린다.
/// 중간에 이 future 를 버려도(중지) 표가 함께 사라져 서버가 정리된다.
pub async fn acquire(spec: &LaunchSpec, note: &(dyn Fn(&str) + Send + Sync)) -> Result<Lease, String> {
    let slot = slot(spec.port);
    let fingerprint = spec.exec_item().fingerprint;
    let mut told = false;
    let deadline = Instant::now() + spec.turn;
    loop {
        if Instant::now() >= deadline {
            let secs = spec.turn.as_secs();
            return Err(tr(
                &format!("같은 포트({})의 다른 모델이 {secs}초가 지나도 비지 않았습니다. 그 모델을 쓰는 작업이나 다른 Connect Code 창을 확인하거나, 에이전트마다 다른 포트를 정하세요.", spec.port),
                &format!("Another model on port {} was still in use after {secs}s. Check the work or the other Connect Code window that uses it, or give each agent its own port.", spec.port),
            ));
        }
        let shared = share(spec.port).await;
        let mut running = slot.running.clone().lock_owned().await;
        if let Some(dead) = running.take_if(|p| !p.alive()) {
            dead.release_port();
        }
        if let Some(process) = running.clone() {
            if process.fingerprint == fingerprint {
                let lease = Lease::new(&slot, Some(process), spec.idle, shared);
                drop(running);
                return wait_ready(spec, lease, None).await;
            }
            // 같은 포트에 다른 모델이 떠 있다 — 아무도 쓰지 않을 때만 끄고 우리 것을 켠다.
            drop(shared);
            if slot.active.load(Ordering::SeqCst) == 0 {
                if let Alone::Yes(hold) = no_other_process(spec.port) {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Some(old) = running.take() {
                            old.stop();
                        }
                        drop(hold);
                    })
                    .await;
                    continue;
                }
            }
            drop(running);
            wait_turn(spec, note, &mut told).await;
            continue;
        }
        let owner = claim_port(spec.port, &fingerprint);
        if matches!(owner, PortOwner::Theirs { same_model: false }) {
            // 다른 창이 다른 모델을 켜 두었다 — 그 창이 다 쓰고 끄면 우리 것을 켠다.
            drop((shared, running));
            wait_turn(spec, note, &mut told).await;
            continue;
        }
        if listening(spec).await {
            // 사용자나 다른 창이 켠 서버 — 그대로 쓰고 끄지 않는다.
            let lease = Lease::new(&slot, None, spec.idle, shared);
            drop(running);
            return wait_ready(spec, lease, None).await;
        }
        let PortOwner::Ours(owner) = owner else {
            // 다른 창이 같은 모델을 켜는 중 — 포트가 열리면 그 서버를 쓴다.
            drop((shared, running));
            tokio::time::sleep(POLL).await;
            continue;
        };
        note(&tr(&format!("모델 서버를 켜는 중 ({})", spec.address()), &format!("Starting the model server ({})", spec.address())));
        let started = Instant::now();
        let process = Arc::new(ServerProcess::spawn(spec)?);
        *locked(&process.owner) = owner;
        *running = Some(process.clone());
        let lease = Lease::new(&slot, Some(process), spec.idle, shared);
        drop(running);
        return wait_ready(spec, lease, Some((started, note))).await;
    }
}

/// 같은 포트의 다른 모델이 비기를 잠깐 기다린다. 기다린다는 말은 한 번만 한다.
async fn wait_turn(spec: &LaunchSpec, note: &(dyn Fn(&str) + Send + Sync), told: &mut bool) {
    if !std::mem::replace(told, true) {
        note(&tr(
            &format!("같은 포트({})의 다른 모델이 일을 마치기를 기다리는 중", spec.port),
            &format!("Waiting for another model on port {} to finish", spec.port),
        ));
    }
    tokio::time::sleep(POLL).await;
}

type StartNote<'a> = Option<(Instant, &'a (dyn Fn(&str) + Send + Sync))>;

async fn wait_ready(spec: &LaunchSpec, mut lease: Lease, started: StartNote<'_>) -> Result<Lease, String> {
    let deadline = Instant::now() + spec.startup;
    loop {
        if ready(spec).await {
            if let Some((at, note)) = started {
                let secs = at.elapsed().as_secs_f64();
                note(&tr(&format!("모델 서버 준비됨 ({secs:.1}초)"), &format!("Model server ready ({secs:.1}s)")));
            }
            return Ok(lease);
        }
        if let Some(process) = lease.process.as_ref().filter(|p| !p.alive()) {
            // 거의 같은 때 다른 창이 먼저 켰으면 우리 것은 포트를 못 잡고 끝난다 — 그 서버를 쓴다.
            if !listening(spec).await {
                let words = process.last_words();
                let log = process.log.display();
                return Err(tr(
                    &format!("모델 서버가 켜지다가 끝났습니다 ({}). 서버 출력: {words} — 전체 로그: {log}", spec.address()),
                    &format!("The model server exited while starting ({}). Server output: {words} — full log: {log}", spec.address()),
                ));
            }
        }
        if Instant::now() >= deadline {
            lease.idle = Duration::ZERO;
            let secs = spec.startup.as_secs();
            let hint = lease.process.as_ref().map(|p| p.last_words()).unwrap_or_default();
            return Err(tr(
                &format!("모델 서버가 {secs}초 안에 {} 에서 응답하지 않았습니다. 실행 인자의 포트와 켜기 제한 시간을 확인하세요. {hint}", spec.address()),
                &format!("The model server did not answer at {} within {secs}s. Check the port in its arguments and the startup limit. {hint}", spec.address()),
            ));
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn listening(spec: &LaunchSpec) -> bool {
    let tries = spec.hosts.iter().map(|ip| tokio::time::timeout(CONNECT_WAIT, tokio::net::TcpStream::connect((*ip, spec.port))));
    futures_util::future::join_all(tries).await.iter().any(|r| matches!(r, Ok(Ok(_))))
}

/// 모델까지 올라왔는가. `/health` 가 있는 서버(llama.cpp · seppia · basalt · ninfer)는 그 답을, 없으면 `/models` 를 본다.
async fn ready(spec: &LaunchSpec) -> bool {
    if !listening(spec).await {
        return false;
    }
    let client = crate::http_pool::shared_async_client();
    let get = |url: String| client.get(url).timeout(PROBE_TIMEOUT).send();
    match get(format!("{}/health", spec.origin)).await {
        Ok(res) if res.status().is_success() => health_is_ready(&res.text().await.unwrap_or_default()),
        Ok(res) if res.status().is_server_error() => false,
        Ok(_) => matches!(get(format!("{}/models", spec.base_url)).await, Ok(res) if !res.status().is_server_error()),
        Err(_) => false,
    }
}

/// 200 으로 답하면서 본문에 "아직 불러오는 중" 이라고 적는 서버가 있다.
fn health_is_ready(body: &str) -> bool {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    v["ready"] != false && !matches!(v["status"].as_str(), Some("loading" | "loading model" | "starting" | "initializing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const FAKE_PORT: &str = "CONNECT_TEST_FAKE_SERVER_PORT";
    const FAKE_MODE: &str = "CONNECT_TEST_FAKE_SERVER_MODE";

    /// 모델 서버 노릇을 하는 자식 프로세스의 본체 — 환경 변수가 없으면(보통의 시험 실행) 바로 끝난다.
    #[test]
    fn fake_server_process() {
        let Ok(port) = std::env::var(FAKE_PORT) else { return };
        let mode = std::env::var(FAKE_MODE).unwrap_or_default();
        if mode == "crash" {
            eprintln!("cannot load model: file is broken");
            std::process::exit(3);
        }
        let born = Instant::now();
        let listener = std::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut buf = [0u8; 2048];
            if stream.read(&mut buf).unwrap_or(0) == 0 {
                continue;
            }
            // 처음 0.6초는 llama.cpp 처럼 503, 그다음부터 준비됨.
            let loading = mode == "never" || born.elapsed() < Duration::from_millis(600);
            let (code, body) = if loading { ("503 Service Unavailable", r#"{"error":"loading"}"#.to_string()) } else { ("200 OK", format!(r#"{{"status":"ok","mode":"{mode}"}}"#)) };
            let asked = String::from_utf8_lossy(&buf);
            let body = if asked.starts_with("POST ") { r#"{"choices":[{"message":{"role":"assistant","content":"ANSWER-FROM-STARTED-SERVER"},"finish_reason":"stop"}]}"#.to_string() } else { body };
            let _ = write!(stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            // 요청을 다 읽지 않고 닫으면 연결이 재설정되어 보낸 답까지 잃는다.
            let _ = stream.shutdown(std::net::Shutdown::Write);
            while stream.read(&mut buf).unwrap_or(0) > 0 {}
        }
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn spec(port: u16, mode: &str, idle: Duration) -> LaunchSpec {
        LaunchSpec {
            program: std::env::current_exe().unwrap(),
            args: ["--exact", "model_server::tests::fake_server_process", "--nocapture"].map(String::from).to_vec(),
            env: vec![(FAKE_PORT.into(), port.to_string()), (FAKE_MODE.into(), mode.into())],
            origin: format!("http://127.0.0.1:{port}"),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            hosts: vec![std::net::Ipv4Addr::LOCALHOST.into()],
            port,
            idle,
            startup: Duration::from_secs(20),
            turn: TURN_WAIT,
        }
    }

    async fn mode_of(port: u16) -> String {
        let body = crate::http_pool::shared_async_client().get(format!("http://127.0.0.1:{port}/health")).send().await.unwrap().text().await.unwrap();
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["mode"].as_str().unwrap_or("").to_string()
    }

    async fn closed_within(spec: &LaunchSpec, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if !listening(spec).await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    fn quiet(_: &str) {}

    /// 켜기 → 준비될 때까지 기다리기 → 함께 쓰기 → 마지막 사용 뒤에만 끄기.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_is_started_shared_and_stopped_after_the_last_use() {
        let spec = spec(free_port(), "a", Duration::from_millis(700));
        let started = Instant::now();
        let (one, two) = tokio::join!(acquire(&spec, &quiet), acquire(&spec, &quiet));
        let (one, two) = (one.unwrap(), two.unwrap());
        assert!(started.elapsed() >= Duration::from_millis(500), "503 인 동안은 준비된 것이 아니다");
        assert!(one.started_here() && Arc::ptr_eq(one.process.as_ref().unwrap(), two.process.as_ref().unwrap()), "하나만 켠다");
        drop(one);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(listening(&spec).await, "아직 쓰는 곳이 있으면 끄지 않는다");
        drop(two);
        // 유휴 시간 안에 다시 쓰면 예전 예약이 끄지 않는다.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let again = acquire(&spec, &quiet).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(listening(&spec).await, "다시 쓰는 서버를 예전 예약이 껐다");
        drop(again);
        assert!(closed_within(&spec, Duration::from_secs(8)).await, "다 쓴 서버가 남았다");
    }

    /// 사용자가 켠 서버는 쓰기만 하고 끄지 않는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_started_by_the_user_is_used_but_never_stopped() {
        let spec = spec(free_port(), "user", Duration::ZERO);
        let own = ServerProcess::spawn(&spec).unwrap();
        while !ready(&spec).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let lease = acquire(&spec, &quiet).await.unwrap();
        assert!(!lease.started_here());
        drop(lease);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(listening(&spec).await, "우리가 켜지 않은 서버를 껐다");
        own.stop();
    }

    /// 같은 포트의 다른 모델은 앞의 사용이 끝난 뒤에 바꿔 켠다.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_model_on_the_same_port_waits_for_its_turn() {
        let port = free_port();
        let (a, b) = (spec(port, "a", Duration::from_secs(30)), spec(port, "b", Duration::ZERO));
        let first = acquire(&a, &quiet).await.unwrap();
        let next = tokio::spawn(async move { acquire(&b, &quiet).await });
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!next.is_finished(), "쓰는 중인 모델을 밀어냈다");
        assert_eq!(mode_of(port).await, "a");
        drop(first);
        let second = next.await.unwrap().unwrap();
        assert_eq!(mode_of(port).await, "b");
        drop(second);
        assert!(closed_within(&a, Duration::from_secs(8)).await);
    }

    /// 켜지다 죽은 서버는 제한 시간을 다 기다리지 않고 서버가 남긴 말로 알린다. 응답하지 않는 서버는 바로 정리한다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_cannot_start_is_reported_and_cleaned_up() {
        let broken = spec(free_port(), "crash", Duration::ZERO);
        let started = Instant::now();
        let why = acquire(&broken, &quiet).await.err().expect("켜지지 않아야 한다");
        assert!(why.contains("file is broken"), "{why}");
        assert!(started.elapsed() < Duration::from_secs(15));

        let mut stuck = spec(free_port(), "never", Duration::from_secs(30));
        stuck.startup = Duration::from_secs(2);
        assert!(acquire(&stuck, &quiet).await.is_err());
        assert!(closed_within(&stuck, Duration::from_secs(8)).await, "응답 없는 서버가 유휴 시간 동안 남았다");
    }

    /// 켜는 도중에 중지해도(future 를 버려도) 서버가 남지 않는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_while_the_server_starts_leaves_nothing_behind() {
        let spec = spec(free_port(), "never", Duration::ZERO);
        let cut = tokio::time::timeout(Duration::from_millis(1500), acquire(&spec, &quiet)).await;
        assert!(cut.is_err());
        assert!(closed_within(&spec, Duration::from_secs(8)).await);
        assert_eq!(slot(spec.port).active.load(Ordering::SeqCst), 0);
    }

    /// 다른 프로세스(여기서는 잠금 파일)가 쓰는 동안에는 끄지 않는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_in_use_by_another_window_is_kept() {
        let spec = spec(free_port(), "a", Duration::ZERO);
        let lease = acquire(&spec, &quiet).await.unwrap();
        let other = share(spec.port).await.unwrap();
        drop(lease);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(listening(&spec).await, "다른 창이 쓰는 서버를 껐다");
        drop(other);
        assert!(closed_within(&spec, Duration::from_secs(10)).await);
    }

    /// M-01: 켜 둔 서버가 죽은 뒤 다른 모델이 그 포트를 쓰면, 예전 표를 쥔 채 기다리지 않고 그 모델이 끝난 뒤 다시 켠다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lease_of_a_dead_server_does_not_block_its_own_retry() {
        let port = free_port();
        let (a, b) = (spec(port, "a", Duration::ZERO), spec(port, "b", Duration::ZERO));
        let held = acquire(&a, &quiet).await.unwrap();
        assert!(held.still_running());
        held.process.as_ref().unwrap().stop();
        assert!(!held.still_running());
        let other = acquire(&b, &quiet).await.unwrap();
        let retry = tokio::spawn(async move {
            // `agent_manager` 의 재시도와 같은 순서.
            let held = Some(held).filter(Lease::still_running);
            assert!(held.is_none());
            acquire(&a, &quiet).await
        });
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!retry.is_finished(), "쓰는 중인 모델을 밀어냈다");
        drop(other);
        let again = tokio::time::timeout(Duration::from_secs(20), retry).await.expect("자기 자리를 기다리며 멈췄다").unwrap().unwrap();
        assert_eq!(mode_of(port).await, "a");
        drop(again);
    }

    /// 비지 않는 포트는 끝없이 기다리지 않고 까닭을 알린다. 연결 테스트의 짧은 한도도 이 기다림에 든다.
    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_for_another_model_ends_with_a_reason() {
        let port = free_port();
        let busy = acquire(&spec(port, "a", Duration::ZERO), &quiet).await.unwrap();
        let started = Instant::now();
        let why = acquire(&spec(port, "b", Duration::ZERO).with_startup_at_most(Duration::from_secs(1)), &quiet).await.err().expect("기다리다 끝나야 한다");
        assert!(why.contains(&port.to_string()), "{why}");
        assert!(started.elapsed() < Duration::from_secs(10));
        drop(busy);
    }

    /// M-25: 다른 창이 같은 포트에 켠 **다른 모델**에는 보내지 않는다. 그 창이 끄면 우리 것을 켠다. 같은 모델이면 함께 쓴다.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_windows_model_on_the_same_port_is_not_used_by_mistake() {
        let port = free_port();
        let (theirs, mine) = (spec(port, "a", Duration::ZERO), spec(port, "b", Duration::ZERO));
        let PortOwner::Ours(owner) = claim_port(port, &theirs.exec_item().fingerprint) else { panic!("비어 있어야 한다") };
        let server = ServerProcess::spawn(&theirs).unwrap();
        while !ready(&theirs).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let same = acquire(&theirs, &quiet).await.unwrap();
        assert!(!same.started_here(), "같은 모델은 그대로 쓴다");
        drop(same);
        let next = tokio::spawn(async move { acquire(&mine, &quiet).await });
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!next.is_finished(), "다른 창의 다른 모델에 보냈다");
        server.stop();
        drop(owner);
        let lease = tokio::time::timeout(Duration::from_secs(20), next).await.unwrap().unwrap().unwrap();
        assert!(lease.started_here());
        assert_eq!(mode_of(port).await, "b");
    }

    /// 하위 에이전트 호출 전체: 승인 전에는 켜지 않고, 승인하면 켜서 답을 받은 뒤 끈다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sub_agent_starts_its_approved_server_and_leaves_it_stopped() {
        use crate::agent_manager::{invoke_sub_agent, AgentsConfig, SubAgentConfig, TaskPayload, ToolAccess};
        let port = free_port();
        let mut sub = SubAgentConfig { id: "elastic".into(), name: "elastic".into(), tool_access: ToolAccess::default(), ..Default::default() };
        sub.server.base_url = format!("http://127.0.0.1:{port}/v1");
        sub.server.model_id = "small".into();
        sub.server.launch = ModelServerLaunch {
            enabled: true,
            program: std::env::current_exe().unwrap().to_string_lossy().into_owned(),
            args: "--exact model_server::tests::fake_server_process --nocapture".into(),
            env: format!("{FAKE_PORT}={port}"),
            idle_sec: 0,
            ..Default::default()
        };
        let cfg = AgentsConfig { enabled: true, sub_agents: vec![sub.clone()], ..Default::default() };
        let payload = TaskPayload {
            task_id: "t".into(),
            stage: "ON_DEMAND".into(),
            objective: "say hi".into(),
            context_summary: String::new(),
            expected_output_format: "text".into(),
            parent_draft: None,
            image_paths: Vec::new(),
        };
        let cwd = std::env::temp_dir();
        let spec = launch_spec(&sub.server).unwrap().unwrap();

        let refused = invoke_sub_agent(&sub, &payload, &cfg, &cwd).await;
        assert!(!refused.ok && !listening(&spec).await, "승인하지 않은 프로그램을 켰다");
        assert!(refused.error.unwrap().contains("/hooks trust"));
        assert_eq!(crate::agent_manager::test_server_connection(&sub.server, &cwd).await.status, "unreachable");
        assert!(!listening(&spec).await, "연결 시험이 승인하지 않은 프로그램을 켰다");

        let items = exec_items(&cfg);
        assert_eq!(items.len(), 1);
        crate::exec_gate::mark_approved(&trust_scope(), &items[0]);
        let done = invoke_sub_agent(&sub, &payload, &cfg, &cwd).await;
        assert!(done.ok, "{:?}", done.error);
        assert!(done.output.contains("ANSWER-FROM-STARTED-SERVER"), "{}", done.output);
        assert!(closed_within(&spec, Duration::from_secs(8)).await, "답을 받은 뒤 서버가 남았다");
    }

    #[test]
    fn arguments_keep_windows_paths_and_quoted_spaces() {
        assert_eq!(split_args(r#"-m "D:\my models\a.gguf"  --port {port}"#).unwrap(), ["-m", r"D:\my models\a.gguf", "--port", "{port}"]);
        assert_eq!(split_args("-c 1 \n -x \"\"").unwrap(), ["-c", "1", "-x", ""]);
        assert!(split_args(r#"-m "open"#).is_err());
        assert_eq!(parse_env("# note\nA=1\n\n B = x=y ").unwrap(), [("A".to_string(), "1".to_string()), ("B".to_string(), "x=y".to_string())]);
        let err = parse_env("SECRETVALUE").unwrap_err();
        assert!(!err.contains("SECRETVALUE"));
    }

    fn server(url: &str) -> AgentServerConfig {
        AgentServerConfig {
            base_url: url.into(),
            launch: ModelServerLaunch {
                enabled: true,
                program: std::env::current_exe().unwrap().to_string_lossy().into_owned(),
                args: "--port {port} --api-key abc123 --token=zzz --max-tokens 9".into(),
                env: "HF_TOKEN=hidden-value".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn only_a_server_on_this_pc_can_be_started() {
        for bad in ["http://192.168.0.5:8018/v1", "https://127.0.0.1:8018/v1", "http://127.0.0.1/v1", "http://example.com:8018/v1", ""] {
            assert!(launch_spec(&server(bad)).unwrap().is_err(), "{bad}");
        }
        for good in ["http://127.0.0.1:8018/v1", "http://localhost:8018/v1/", "http://[::1]:8018/v1"] {
            let spec = launch_spec(&server(good)).unwrap().unwrap();
            assert_eq!((spec.port, spec.args[1].as_str()), (8018, "8018"), "{good}");
        }
        let mut off = server("http://127.0.0.1:8018/v1");
        off.inherit_main = true;
        assert!(launch_spec(&off).is_none(), "메인 서버를 따르는 에이전트는 켤 서버가 없다");
        off.inherit_main = false;
        off.launch.program = "llama-server.exe".into();
        assert!(launch_spec(&off).unwrap().is_err(), "전체 경로가 아니면 켜지 않는다");
        off.launch.enabled = false;
        assert!(launch_spec(&off).is_none());
    }

    #[test]
    fn approval_shows_the_command_without_secrets_and_changes_with_it() {
        let base = server("http://127.0.0.1:8018/v1");
        let item = |s: &AgentServerConfig| launch_spec(s).unwrap().unwrap().exec_item();
        let shown = item(&base).detail;
        for secret in ["abc123", "zzz", "hidden-value"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert!(shown.contains("--max-tokens 9") && shown.contains("HF_TOKEN"), "{shown}");
        for change in [
            |s: &mut AgentServerConfig| s.launch.args.push_str(" -x"),
            |s: &mut AgentServerConfig| s.launch.env = "HF_TOKEN=other".into(),
            |s: &mut AgentServerConfig| s.base_url = "http://127.0.0.1:8019/v1".into(),
        ] {
            let mut other = base.clone();
            change(&mut other);
            assert_ne!(item(&other).fingerprint, item(&base).fingerprint);
        }
        // 유휴 시간만 바꾸면 다시 묻지 않는다.
        let mut idle = base.clone();
        idle.launch.idle_sec = 5;
        assert_eq!(item(&idle).fingerprint, item(&base).fingerprint);
    }

    #[test]
    fn settings_without_a_launch_section_stay_as_they_were() {
        let old: AgentServerConfig = serde_json::from_str(r#"{"baseUrl":"http://127.0.0.1:8000/v1"}"#).unwrap();
        assert!(!old.launch.enabled);
        assert!(serde_json::to_value(&old).unwrap().get("launch").is_none(), "쓰지 않는 칸은 파일에 남기지 않는다");
        let new: AgentServerConfig = serde_json::from_str(r#"{"launch":{"enabled":true,"idleSec":7}}"#).unwrap();
        assert_eq!((new.launch.idle_sec, new.launch.startup_timeout_sec), (7, 180));
    }

    #[test]
    fn loading_answers_are_not_ready() {
        assert!(health_is_ready(r#"{"status":"ok","ready":true}"#) && health_is_ready("OK"));
        assert!(!health_is_ready(r#"{"status":"loading"}"#) && !health_is_ready(r#"{"status":"ok","ready":false}"#));
    }
}
