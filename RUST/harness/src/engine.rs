//! 자식 엔진 — 시작, 출력 전달, 종료 대기, 정리.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

use crate::webview::{flush, js_literal, lock, Cmd};

/// 자식 엔진이 쓰는 데이터 폴더(임시, 하네스 프로세스마다 하나).
pub fn data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("connect-harness-data-{}", std::process::id()))
}

/// 자식 엔진을 사용자의 데이터 폴더에서 떼어 놓는다. 그대로 두면 사용자의 훅과 하위 에이전트가 함께 돌아
/// (하네스 지시가 사용자의 서버로 나간다) 결과가 달라지고, 실행 기록이 사용자 폴더에 쌓인다.
/// `APPDATA` 는 예전 위치의 `agents_config.json`, `CONNECT_CLAUDE_HOME` 은 `~/.claude` 를 가린다.
pub fn isolate(command: &mut Command) {
    let root = data_dir();
    command
        .env("CONNECT_CODE_DATA_DIR", &root)
        .env("CONNECT_CODE_LOG_DIR", root.join("logs"))
        .env("CONNECT_CLAUDE_HOME", root.join("claude-home"))
        .env("APPDATA", root.join("appdata"));
}

/// 살아 있는 자식 엔진 pid — 감시·패닉 종료가 `Drop` 없이 끝나도 고아 프로세스를 남기지 않게 한다.
static LIVE_CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// 살아 있는 자식 엔진을 모두 정리한다(프로세스 트리 포함).
pub fn kill_live_children() {
    let pids: Vec<u32> = lock(&LIVE_CHILDREN).drain(..).collect();
    for pid in pids {
        connect_engine::tools::kill_process_tree(pid);
    }
}

/// 엔진 출력 때문에 이벤트 루프에 쌓인 `Fire` 수 — 화면이 못 따라가면 엔진 출력 읽기를 늦춘다(plan/44 S-04).
static QUEUED_FIRES: AtomicUsize = AtomicUsize::new(0);
/// 이 수를 넘게 쌓이면 리더가 잠시 쉰다. 정상 시나리오에서는 한 자리 수다.
const MAX_QUEUED_FIRES: usize = 512;
/// 역압으로 쉬는 시간의 상한 — 화면이 멈춰 있어도 리더가 영원히 멈추지 않는다.
const FIRE_BACKPRESSURE_MAX: Duration = Duration::from_secs(5);

/// 이벤트 루프가 `Fire` 하나를 처리했다 — 세어 둔 수를 내린다(세지 않은 `Fire` 는 0 아래로 내리지 않는다).
pub fn fire_delivered() {
    loop {
        let n = QUEUED_FIRES.load(Ordering::SeqCst);
        if n == 0 || QUEUED_FIRES.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            break;
        }
    }
}

/// 엔진 출력 묶음을 이벤트 루프로 보낸다. 화면이 못 따라가 쌓였으면 잠시 기다린다(파이프를 안 읽으면 엔진이 스스로 느려진다).
fn send_fire(proxy: &EventLoopProxy<Cmd>, script: String) {
    let started = Instant::now();
    while QUEUED_FIRES.load(Ordering::SeqCst) >= MAX_QUEUED_FIRES && started.elapsed() < FIRE_BACKPRESSURE_MAX {
        thread::sleep(Duration::from_millis(2));
    }
    QUEUED_FIRES.fetch_add(1, Ordering::SeqCst);
    if proxy.send_event(Cmd::Fire(script)).is_err() {
        fire_delivered();
    }
}

/// 아직 끝나지 않은 출력 리더 수 — 0 이면 stdout 은 화면에 반영됐고 stderr 꼬리도 다 모였다.
type Readers = Arc<(Mutex<u8>, Condvar)>;

/// 리더 스레드가 어떤 경로로 끝나든(EOF·오류·패닉) 수를 내린다.
struct ReaderDone(Readers);

impl ReaderDone {
    fn new(readers: &Readers) -> Self {
        *lock(&readers.0) += 1;
        ReaderDone(readers.clone())
    }
}

impl Drop for ReaderDone {
    fn drop(&mut self) {
        let mut live = lock(&self.0 .0);
        *live = live.saturating_sub(1);
        self.0 .1.notify_all();
    }
}

/// 자식 엔진 프로세스 안전 래퍼 — Drop 시 남은 하위 프로세스 트리까지 정리(BUG-012).
pub struct ChildGuard {
    child: Option<std::process::Child>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    readers: Readers,
}

impl ChildGuard {
    /// 이미 끝났으면 종료 코드(신호로 끝났으면 -1), 아직 돌면 `None`.
    pub fn exit_code(&mut self) -> Option<i32> {
        match self.child.as_mut()?.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            _ => None,
        }
    }

    /// 출력의 마지막 줄까지 반영될 때까지 기다린다. 한도 안에 못 끝나면 `false`
    /// (엔진이 띄운 하위 프로세스가 파이프를 잡고 있을 때) — 호출자는 그래도 진행한다.
    pub fn wait_drained(&self, timeout: Duration) -> bool {
        let (live, cv) = &*self.readers;
        let guard = lock(live);
        let (guard, _) = cv.wait_timeout_while(guard, timeout, |n| *n > 0).unwrap_or_else(|e| e.into_inner());
        *guard == 0
    }

    /// 끝났고 출력도 다 반영됐다 — 화면이 더 바뀔 일이 없다.
    pub fn finished(&mut self) -> bool {
        self.exit_code().is_some() && self.wait_drained(Duration::ZERO)
    }

    /// 자식이 끝나길 기다린다. 한도를 넘기면 트리째 끝내고 `None`.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<i32> {
        let child = self.child.as_mut()?;
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.wait_drained(Duration::from_secs(2));
                    return Some(status.code().unwrap_or(-1));
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Ok(None) => {
                    connect_engine::tools::kill_process_tree(child.id());
                    let _ = child.kill();
                    return None;
                }
                Err(_) => return None,
            }
        }
    }

    /// 실패 사유로 붙일 엔진 상태 — 종료 코드(또는 실행 중)와 stderr 끝부분.
    pub fn diag(&mut self) -> String {
        let state = match self.exit_code() {
            Some(code) => {
                // 방금 죽은 엔진의 stderr 가 아직 모이는 중일 수 있다.
                self.wait_drained(Duration::from_millis(500));
                format!("engine exited with code {code}")
            }
            None => "engine still running".to_string(),
        };
        let tail: Vec<String> = lock(&self.stderr_tail).iter().rev().take(5).rev().cloned().collect();
        if tail.is_empty() {
            format!("{state}; no stderr output")
        } else {
            format!("{state}; stderr: {}", tail.join(" | "))
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            lock(&LIVE_CHILDREN).retain(|p| *p != c.id());
            if matches!(c.try_wait(), Ok(None)) {
                connect_engine::tools::kill_process_tree(c.id());
                let _ = c.kill();
                let _ = c.wait();
            }
            // 다음 시나리오의 새 화면에 이 실행의 출력이 섞이지 않게.
            self.wait_drained(Duration::from_secs(2));
        }
    }
}

/// stderr 꼬리 — 최근 20줄, 줄마다 300자까지.
fn push_tail(tail: &mut VecDeque<String>, line: String) {
    if line.trim().is_empty() {
        return;
    }
    tail.push_back(line.chars().take(300).collect());
    while tail.len() > 20 {
        tail.pop_front();
    }
}

/// 여러 줄을 한 번에 화면에 넘기는 스크립트. 화면 오류는 버리지 않고 IPC 로 알린다.
fn deliver_script(literals: &[String]) -> String {
    format!(
        "(function(a){{for(var i=0;i<a.length;i++){{try{{window.__onMessage&&window.__onMessage(a[i]);}}\
         catch(e){{window.ipc.postMessage(JSON.stringify({{type:'__harnessJsError',error:String(e)}}));}}}}}})([{}])",
        literals.join(",")
    )
}

/// stdout / stderr 한 줄 버퍼 상한(16 MiB). 비정상 대용량 줄에서 메모리 폭주를 막는다.
const MAX_LINE_BUFFER_BYTES: usize = 16 * 1024 * 1024;

/// `cap` 바이트까지만 버퍼에 모으고, 초과분은 다음 개행(`\\n`) 또는 EOF 까지 소모해 파이프를 비운다.
fn read_capped_line<R: std::io::BufRead>(reader: &mut R, buf: &mut Vec<u8>, cap: usize) -> std::io::Result<usize> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let avail = match reader.fill_buf() {
            Ok([]) => break,
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let nl = avail.iter().position(|&b| b == b'\n');
        let take = nl.map_or(avail.len(), |i| i + 1);
        let space = cap.saturating_sub(buf.len());
        let copy_n = take.min(space);
        if copy_n > 0 {
            buf.extend_from_slice(&avail[..copy_n]);
        }
        reader.consume(take);
        total += take;
        if nl.is_some() {
            break;
        }
    }
    Ok(total)
}

/// 엔진을 띄우고 stdout 을 웹뷰로 전파, stderr 의 끝부분을 모아 둔다.
pub fn spawn(mut command: Command, proxy: &EventLoopProxy<Cmd>) -> std::io::Result<ChildGuard> {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    lock(&LIVE_CHILDREN).push(child.id());

    let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let readers: Readers = Arc::default();
    if let Some(stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        let done = ReaderDone::new(&readers);
        thread::spawn(move || {
            let _done = done;
            let mut reader = std::io::BufReader::new(stderr);
            let mut buf = Vec::new();
            while matches!(read_capped_line(&mut reader, &mut buf, MAX_LINE_BUFFER_BYTES), Ok(n) if n > 0) {
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                push_tail(&mut lock(&tail), line);
            }
        });
    }
    if let Some(stdout) = child.stdout.take() {
        let proxy = proxy.clone();
        let tail = stderr_tail.clone();
        let done = ReaderDone::new(&readers);
        thread::spawn(move || {
            let _done = done;
            let mut reader = std::io::BufReader::new(stdout);
            let mut buf: Vec<u8> = Vec::new();
            let mut batch: Vec<String> = Vec::new();
            loop {
                match read_capped_line(&mut reader, &mut buf, MAX_LINE_BUFFER_BYTES) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
                // 잘못된 UTF-8 한 줄이 전달을 멈추지 않게 깨진 글자만 바꾸고 계속 읽는다(안 읽으면 엔진이 파이프에서 멈춘다).
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\n', '\r']);
                if !line.is_empty() {
                    // 엔진은 시작 실패 사유를 stderr 가 아니라 `error` 이벤트(stdout)로 낸다 — 진단에 쓰도록 꼬리에도 남긴다.
                    if line.contains("\"error\"") && serde_json::from_str::<Value>(line).map(|v| v["type"] == "error").unwrap_or(false) {
                        push_tail(&mut lock(&tail), format!("stdout: {line}"));
                    }
                    batch.push(js_literal(line));
                }
                // 이미 받아 둔 다음 줄이 있으면 함께 보낸다(기다리지 않는다).
                if batch.len() < 32 && reader.buffer().contains(&b'\n') {
                    continue;
                }
                if !batch.is_empty() {
                    // 이벤트 루프가 끝났어도 파이프는 계속 비운다.
                    send_fire(&proxy, deliver_script(&batch));
                    batch.clear();
                }
            }
            if !batch.is_empty() {
                send_fire(&proxy, deliver_script(&batch));
            }
            flush(&proxy);
        });
    }
    Ok(ChildGuard { child: Some(child), stderr_tail, readers })
}

/// 승인 결정 이름 → (허용 여부, 항상 기억, 이번 실행 동안 기억). 모르는 값은 이번만 허용으로 본다.
pub fn decision_flags(decision: &str) -> (bool, bool, bool) {
    match decision {
        "deny" => (false, false, false),
        "allowAlways" => (true, true, false),
        "allowForRun" => (true, false, true),
        _ => (true, false, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_engines_are_kept_out_of_the_user_data_folder() {
        let mut command = Command::new("unused");
        isolate(&mut command);
        let envs: std::collections::HashMap<_, _> = command.get_envs().collect();
        for key in ["CONNECT_CODE_DATA_DIR", "CONNECT_CODE_LOG_DIR", "CONNECT_CLAUDE_HOME", "APPDATA"] {
            let value = envs.get(std::ffi::OsStr::new(key)).copied().flatten().expect(key);
            let path = std::path::Path::new(value);
            assert!(path.is_absolute() && path.starts_with(data_dir()), "{key}={path:?}");
        }
        assert!(data_dir().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn fire_counter_never_goes_below_zero() {
        // 다른 시험과 같은 전역 수를 쓰므로 절대값이 아니라 "0 아래로 내려가지 않는다"만 본다.
        for _ in 0..(MAX_QUEUED_FIRES + 5) {
            fire_delivered();
        }
        assert!(QUEUED_FIRES.load(Ordering::SeqCst) < MAX_QUEUED_FIRES, "세지 않은 처리가 수를 감아 올리면 안 된다");
    }

    #[test]
    fn wait_drained_returns_when_both_readers_finish_and_times_out_otherwise() {
        let readers: Readers = Arc::default();
        let guard = ChildGuard { child: None, stderr_tail: Arc::default(), readers: readers.clone() };
        let (stdout, stderr) = (ReaderDone::new(&readers), ReaderDone::new(&readers));
        drop(stdout);
        assert!(!guard.wait_drained(Duration::from_millis(30)), "stderr 가 남아 있으면 false");
        let t = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(stderr);
        });
        assert!(guard.wait_drained(Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(2), "신호 즉시 깨어난다");
        h.join().unwrap();
    }

    #[test]
    fn decision_flags_map_every_button_the_page_can_send() {
        assert_eq!(decision_flags("allowOnce"), (true, false, false));
        assert_eq!(decision_flags("allowForRun"), (true, false, true));
        assert_eq!(decision_flags("allowAlways"), (true, true, false));
        assert_eq!(decision_flags("deny"), (false, false, false));
        assert_eq!(decision_flags("unknown"), (true, false, false));
    }

    #[test]
    fn stderr_tail_keeps_only_the_latest_twenty_trimmed_lines() {
        let mut tail = VecDeque::new();
        push_tail(&mut tail, "   ".to_string());
        assert!(tail.is_empty(), "blank lines are not kept");
        for i in 0..30 {
            push_tail(&mut tail, format!("line {i}"));
        }
        assert_eq!(tail.len(), 20);
        assert_eq!(tail.front().unwrap(), "line 10");
        push_tail(&mut tail, "x".repeat(1000));
        assert_eq!(tail.back().unwrap().chars().count(), 300);
    }

    #[test]
    fn read_capped_line_truncates_oversized_line_and_drains_to_next_newline() {
        let mut data = vec![b'a'; 128];
        data.push(b'\n');
        data.extend_from_slice(b"next-line\n");
        let mut reader = std::io::BufReader::with_capacity(16, std::io::Cursor::new(data));
        let mut buf = Vec::new();

        let n1 = read_capped_line(&mut reader, &mut buf, 32).unwrap();
        assert_eq!(n1, 129);
        assert_eq!(buf.len(), 32);

        let n2 = read_capped_line(&mut reader, &mut buf, 32).unwrap();
        assert_eq!(n2, 10);
        assert_eq!(&buf, b"next-line\n");

        assert_eq!(read_capped_line(&mut reader, &mut buf, 32).unwrap(), 0);
    }
}
