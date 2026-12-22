//! 웹뷰 쪽 도구 — UI 스레드로 가는 커맨드, IPC 대기열, `eval` · DOM 대기.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

/// 메인(UI) 스레드로 가는 커맨드.
pub enum Cmd {
    Eval(String, mpsc::Sender<String>),
    /// 결과를 기다리지 않는다 — 엔진 출력을 화면에 넘기는 길(줄마다 왕복하지 않게).
    Fire(String),
    /// 앞서 보낸 스크립트가 웹뷰에서 실행된 뒤 알린다.
    Flush(mpsc::Sender<()>),
    Reload(mpsc::Sender<()>),
    Exit,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // 다른 스레드가 패닉하며 잠금을 쥐고 있었어도(오염) 데이터는 그대로 쓴다 — 하네스가 거기서 죽지 않게.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 웹뷰→호스트 IPC 메시지 대기열. 도착 즉시 기다리는 쪽을 깨운다.
#[derive(Default)]
pub struct IpcBus {
    queue: Mutex<VecDeque<Value>>,
    arrived: Condvar,
    /// 상한을 넘어 버린 적이 있는지 — 알림은 한 번만.
    overflowed: std::sync::atomic::AtomicBool,
}

/// 화면→호스트 대기열의 상한(plan/44 S-04) — 정상 시나리오는 수백 건이다. 넘으면 가장 오래된 것부터 버린다.
const MAX_QUEUED_IPC: usize = 4096;

impl IpcBus {
    pub fn push(&self, msg: Value) {
        {
            let mut queue = lock(&self.queue);
            if queue.len() >= MAX_QUEUED_IPC {
                queue.pop_front();
                if !self.overflowed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    crate::report::log(&format!("       (화면 메시지가 {MAX_QUEUED_IPC}건을 넘어 오래된 것부터 버립니다)"));
                }
            }
            queue.push_back(msg);
        }
        self.arrived.notify_all();
    }

    pub fn clear(&self) {
        lock(&self.queue).clear();
    }

    /// 조건에 맞는 첫 메시지를 `timeout` 안에 꺼낸다.
    pub fn wait(&self, timeout: Duration, pred: impl Fn(&Value) -> bool) -> Option<Value> {
        let guard = lock(&self.queue);
        let (mut queue, _) = self
            .arrived
            .wait_timeout_while(guard, timeout, |q| !q.iter().any(&pred))
            .unwrap_or_else(|e| e.into_inner());
        let at = queue.iter().position(&pred)?;
        queue.remove(at)
    }
}

/// JSON 으로 직렬화돼 돌아온 `eval` 결과를 푼다 — 문자열이면 따옴표·이스케이프(`\n` · `\"` · `\uXXXX`)를 풀고,
/// 그 밖의 값(`null` · 숫자 · 불리언)은 원문 그대로 돌려준다.
pub fn decode_eval(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        _ => raw.to_string(),
    }
}

/// JS 소스에 넣을 문자열 리터럴 — JSON 문자열은 그대로 유효한 JS 리터럴이다(따옴표·역슬래시·제어 문자 모두 이스케이프).
pub fn js_literal(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// UI 스레드에 `eval` 을 보내고 결과를 기다린다. 시간 초과·이벤트 루프 종료는 사유를 찍고 빈 문자열을 돌려준다.
pub fn eval(proxy: &EventLoopProxy<Cmd>, js: &str, timeout: Duration) -> String {
    let (tx, rx) = mpsc::channel();
    if proxy.send_event(Cmd::Eval(js.to_string(), tx)).is_err() {
        crate::report::log("       (eval 실패: 이벤트 루프가 끝났다)");
        return String::new();
    }
    match rx.recv_timeout(timeout) {
        Ok(raw) => decode_eval(&raw),
        Err(e) => {
            let head: String = js.chars().take(60).collect();
            crate::report::log(&format!("       (eval 실패: {e} — {head}…)"));
            String::new()
        }
    }
}

/// 앞서 `Fire` 로 보낸 스크립트가 실행될 때까지 기다린다.
pub fn flush(proxy: &EventLoopProxy<Cmd>) {
    let (tx, rx) = mpsc::channel();
    if proxy.send_event(Cmd::Flush(tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }
}

/// `expr`(JS 표현식)이 비어 있지 않은 문자열을 줄 때까지 기다린다. 100ms 마다 묻지 않고 DOM 이 바뀔 때
/// 화면이 알려 준다. `gone` 이 참이 되면(엔진이 끝났고 출력도 다 반영됨) 250ms 만 더 보고 포기한다.
pub fn wait_for_dom(
    proxy: &EventLoopProxy<Cmd>,
    bus: &IpcBus,
    expr: &str,
    timeout: Duration,
    mut gone: impl FnMut() -> bool,
) -> String {
    static TOKEN: AtomicUsize = AtomicUsize::new(0);
    let token = format!("d{}", TOKEN.fetch_add(1, Ordering::SeqCst));
    let script = format!(
        "(function(tok){{var fn=function(){{return ({expr});}};\
         var send=function(v){{window.ipc.postMessage(JSON.stringify({{type:'__harnessDomReady',token:tok,value:String(v)}}));}};\
         var ok=function(){{try{{var v=fn();if(v&&v!=='null'){{send(v);return true;}}}}catch(e){{}}return false;}};\
         if(ok()) return;\
         var all=window.__harnessObservers=window.__harnessObservers||{{}};\
         var obs=all[tok]=new MutationObserver(function(){{if(ok()){{obs.disconnect();delete all[tok];}}}});\
         obs.observe(document.documentElement,{{childList:true,subtree:true,characterData:true,attributes:true}});\
         }})('{token}')"
    );
    if proxy.send_event(Cmd::Fire(script)).is_err() {
        return String::new();
    }
    let deadline = Instant::now() + timeout;
    let mut gone_at: Option<Instant> = None;
    while Instant::now() < deadline {
        let slice = deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(100));
        if let Some(m) = bus.wait(slice, |m| m["type"] == "__harnessDomReady" && m["token"] == token.as_str()) {
            return m["value"].as_str().unwrap_or("").to_string();
        }
        if gone_at.is_some_and(|t| t.elapsed() > Duration::from_millis(250)) {
            break;
        }
        if gone_at.is_none() && gone() {
            gone_at = Some(Instant::now());
        }
    }
    let _ = proxy.send_event(Cmd::Fire(format!(
        "(function(a){{if(a&&a['{token}']){{a['{token}'].disconnect();delete a['{token}'];}}}})(window.__harnessObservers)"
    )));
    String::new()
}

// ---------------------------------------------------------------- WebView2 데이터 폴더

/// 오래된(이전 실행이 남긴) 웹뷰 데이터 폴더를 치우는 기준.
const STALE_WEBVIEW_DIR_AGE: Duration = Duration::from_secs(6 * 3600);

fn webview_data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("connect-harness-wv-{}", std::process::id()))
}

/// WebView2 사용자 데이터 폴더를 exe 옆이 아닌 임시 폴더에 둔다(설치 폴더가 쓰기 불가여도, 동시 실행끼리도 안전).
/// 이미 `WEBVIEW2_USER_DATA_FOLDER` 가 있으면 그것을 존중한다.
pub fn prepare_webview_data_dir() {
    sweep_stale_webview_dirs(&std::env::temp_dir(), STALE_WEBVIEW_DIR_AGE);
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", webview_data_dir());
    }
}

pub fn remove_webview_data_dir() {
    let dir = webview_data_dir();
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").map(PathBuf::from).as_deref() != Some(dir.as_path()) {
        return; // 우리가 만든 폴더가 아니다.
    }
    remove_dir_retrying(&dir);
}

/// 임시 폴더를 지운다. 웹뷰나 엔진을 끝낸 직후에는 아직 파일을 쥐고 있을 수 있어 잠깐 기다리며 다시 시도한다.
pub fn remove_dir_retrying(dir: &Path) {
    for _ in 0..30 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// 이전 실행이 남긴 `connect-harness-wv-*` · `connect-harness-data-*` 폴더 중 `max_age` 이상 된 것을 지운다(지금 실행 중인 다른 하네스의 것은 건드리지 않는다).
fn sweep_stale_webview_dirs(temp: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !["connect-harness-wv-", "connect-harness-data-"].iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn ipcbus_drops_the_oldest_messages_past_its_cap() {
        let bus = IpcBus::default();
        for i in 0..(MAX_QUEUED_IPC + 10) {
            bus.push(serde_json::json!({ "type": "m", "i": i }));
        }
        assert_eq!(lock(&bus.queue).len(), MAX_QUEUED_IPC);
        assert!(bus.wait(Duration::from_millis(10), |m| m["i"] == 0).is_none(), "가장 오래된 것은 버려졌다");
        assert!(bus.wait(Duration::from_millis(10), |m| m["i"] == (MAX_QUEUED_IPC + 9) as u64).is_some(), "최근 것은 남는다");
    }

    #[test]
    fn ipcbus_wakes_immediately_on_push_and_keeps_other_messages() {
        let bus = Arc::new(IpcBus::default());
        assert!(bus.wait(Duration::from_millis(30), |_| true).is_none());
        bus.push(serde_json::json!({ "type": "other" }));
        let pusher = bus.clone();
        let started = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            pusher.push(serde_json::json!({ "type": "prompt" }));
        });
        let got = bus.wait(Duration::from_secs(5), |m| m["type"] == "prompt");
        assert_eq!(got.unwrap()["type"], "prompt");
        assert!(started.elapsed() < Duration::from_secs(2));
        h.join().unwrap();
        assert!(bus.wait(Duration::ZERO, |m| m["type"] == "other").is_some());
    }

    #[test]
    fn decode_eval_unescapes_json_strings_and_keeps_other_values() {
        assert_eq!(decode_eval("\"clicked\""), "clicked");
        assert_eq!(decode_eval("\"\""), "");
        assert_eq!(decode_eval("\"a\\nb\\\"c\\\"\""), "a\nb\"c\"");
        assert_eq!(decode_eval("\"\\uD55C\\uAE00\""), "한글");
        assert_eq!(decode_eval("null"), "null");
        assert_eq!(decode_eval("42"), "42");
        assert_eq!(decode_eval("true"), "true");
        assert_eq!(decode_eval(""), "");
    }

    #[test]
    fn js_literal_is_a_safe_javascript_string_for_any_engine_line() {
        let nasty = "a'b\"c\\d\r\n\u{2028}</script>한글";
        let lit = js_literal(nasty);
        assert!(lit.starts_with('"') && lit.ends_with('"'));
        assert!(!lit.contains('\n') && !lit.contains('\r'), "raw line breaks would break the JS source: {lit}");
        // JSON → JS 리터럴 왕복: 풀면 원문이 그대로다.
        assert_eq!(decode_eval(&lit), nasty);
    }

    #[test]
    fn stale_webview_dirs_are_swept_but_fresh_and_foreign_ones_are_kept() {
        let dir = std::env::temp_dir().join(format!("connect-harness-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("connect-harness-wv-111");
        let data = dir.join("connect-harness-data-111");
        std::fs::create_dir_all(&data).unwrap();
        let other = dir.join("unrelated-folder");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        // 한도가 0 이면 방금 만든 것도 "오래된" 것 — 이름이 맞는 것만 지운다.
        sweep_stale_webview_dirs(&dir, Duration::from_secs(0));
        assert!(!mine.exists() && !data.exists(), "matching old folders are removed");
        assert!(other.exists(), "an unrelated folder is never touched");
        // 한도가 길면 아무것도 지우지 않는다.
        std::fs::create_dir_all(&mine).unwrap();
        sweep_stale_webview_dirs(&dir, Duration::from_secs(3600));
        assert!(mine.exists(), "a fresh folder is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
