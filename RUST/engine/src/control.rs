//! 조종 파일 — 원본 `vs2022/ConnectCode.Vs2022/Engine/ControlFile.cs` 의 핵심.
//!
//! 엔진으로 들어가는 유일한 통로. 엔진은 실행 중에 250ms마다
//! `<조종 파일>.inbox/*.json` 을 이름 순으로 폴링하고, 읽기 전에 rename 으로
//! 옮긴 뒤 읽고 지운다. 이 모듈은 **쓰기** 쪽(호스트)이다.
//!
//! 형식 두 가지:
//!   { "prompts":   [ { "text": "...", "mode": "queue|inject|abort-redirect" } ] }
//!   { "responses": [ { "kind": "permission", "requestId": "...", "approved": true } ] }

use serde_json::json;
use std::path::{Path, PathBuf};

static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 조종 파일 이름에서 `.json` 을 뗀 뒤 `.inbox` — 원본 `InboxFor`.
pub fn inbox_for(control_file: &Path) -> PathBuf {
    let dir = control_file.parent().unwrap_or_else(|| Path::new("."));
    let name = control_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    dir.join(format!("{stem}.inbox"))
}

fn write_json(control_file: &Path, payload: serde_json::Value) -> std::io::Result<()> {
    if control_file.as_os_str().is_empty() {
        return Ok(());
    }
    let inbox = inbox_for(control_file);
    std::fs::create_dir_all(&inbox)?;
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("{ts:020}-{:010}-{}.json", seq, uuid::Uuid::new_v4().simple());
    let target = inbox.join(&name);
    let temp = target.with_extension("json.tmp");
    // UTF-8 without BOM — 원본과 같은 이유(BOM 이 있으면 엔진의 JSON.parse 가 깨진다).
    std::fs::write(&temp, payload.to_string())?;
    std::fs::rename(&temp, &target)?;
    Ok(())
}

/// 프롬프트 하나 — 원본 `WritePrompt`.
pub fn write_prompt(control_file: &Path, text: &str, mode: &str) -> std::io::Result<()> {
    write_prompt_with_id(control_file, text, mode, None)
}

/// 프롬프트 하나 + 화면 지시 ID(`clientId`, R183-07) — 웹뷰가 `streamStart.promptIds` 로
/// 자기 말풍선의 "대기 중" 표시를 떼고 그 바로 아래에 답을 그리도록 ID를 함께 전달한다.
pub fn write_prompt_with_id(
    control_file: &Path,
    text: &str,
    mode: &str,
    prompt_id: Option<&str>,
) -> std::io::Result<()> {
    let mut entry = json!({ "text": text, "mode": mode });
    if let Some(id) = prompt_id.map(str::trim).filter(|s| !s.is_empty()) {
        entry["clientId"] = json!(id);
    }
    write_json(control_file, json!({ "prompts": [entry] }))
}

/// 웹뷰 조향 값을 엔진이 아는 셋으로 — 원본 `NormalizePromptMode`.
pub fn normalize_prompt_mode(mode: &str) -> &'static str {
    match mode {
        "inject" => "inject",
        "abort-redirect" => "abort-redirect",
        _ => "queue",
    }
}

/// 실행 중에 친 `/cancel` 인지 — 원본 `IsStopCommand`.
pub fn is_stop_command(text: &str) -> bool {
    let word = text.trim().to_lowercase();
    let word = word.strip_prefix('/').unwrap_or(&word);
    matches!(word, "cancel" | "cancelomc" | "stopomc")
}

/// 멈춤 — 원본 `WriteAbort`. 빈 텍스트로는 큐에 안 들어가므로 한 칸을 준다.
pub fn write_abort(control_file: &Path) -> std::io::Result<()> {
    write_prompt(control_file, " ", "abort-redirect")
}

/// 엔진이 읽을 조종 메시지 파일 — inbox 의 `*.json`(이름 순) 다음에 `--queue-control-file` 경로 자체.
///
/// RC-3(실행 QA 4차 2026-12-03): `run --help` 는 "그 경로에 JSON 파일을 쓰면 한 번 읽고 지운다" 고
/// 적지만 엔진은 inbox 만 봤다 — 그 경로에 쓴 응답 · 프롬프트는 영원히 읽히지 않았다. 원본
/// `RuntimeController` 도 inbox 와 조종 파일을 차례로 폴링했다(`ControlFile.cs` 주석). 호스트 셋
/// (데스크톱 · VS Code · VS 2022)은 모두 inbox 에 쓰므로 그 동작은 바뀌지 않는다.
pub fn pending_message_files(control_file: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = match std::fs::read_dir(inbox_for(control_file)) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    if !control_file.as_os_str().is_empty() && control_file.is_file() {
        files.push(control_file.to_path_buf());
    }
    files
}

/// `--daemon` 종료 요청(`{"shutdown":true}` 또는 `{"command":"shutdown"}`)인가.
pub fn is_shutdown_message(msg: &serde_json::Value) -> bool {
    msg["shutdown"].as_bool() == Some(true) || msg["command"].as_str() == Some("shutdown")
}

/// 꺼낸 종료 요청을 조종 파일별로 기억한다. inbox 는 꺼내면 지워지므로, 실행 중의 읽기 경로
/// (승인·질문 대기, 도구 사이 drain)가 종료 요청을 꺼내면 여기에 남겨야 유휴 루프가 안다 —
/// 예전엔 프롬프트만 해석하고 버려 데몬이 끝나지 않았다 (37차 QA BUG-1210-003).
/// 시험이 같은 프로세스에서 여러 데몬을 돌리므로 전역 플래그가 아니라 경로별로 둔다.
fn shutdown_requests() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::OnceLock::new();
    SET.get_or_init(Default::default)
}

pub fn note_shutdown_request(control_file: &Path) {
    if let Ok(mut set) = shutdown_requests().lock() {
        set.insert(control_file.to_path_buf());
    }
}

/// 종료 요청이 와 있는가(지우지 않는다).
pub fn shutdown_requested(control_file: &Path) -> bool {
    shutdown_requests().lock().map(|set| set.contains(control_file)).unwrap_or(false)
}

/// 종료 요청을 꺼낸다(있었으면 true, 기억에서 지운다).
pub fn take_shutdown_request(control_file: &Path) -> bool {
    shutdown_requests().lock().map(|mut set| set.remove(control_file)).unwrap_or(false)
}

/// 조종 inbox(와 조종 파일 자체)에 `abort-redirect` 신호가 들어왔는지 비파괴로 확인한다(일반 queue/inject 는 건드리지 않는다, `R-02`).
pub fn has_pending_abort(control_file: &Path) -> bool {
    for p in pending_message_files(control_file) {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}')) {
                if crate::p16_admission::parse_control_prompts(&v)
                    .iter()
                    .any(|pr| pr.mode == crate::p16_admission::QueuedPromptMode::AbortRedirect)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// 승인 응답 — 원본 `WritePermissionResponse`. `approved` 는 반드시 boolean.
/// `remember` — 원본 `permissionDecision.decision` 의 `allowAlways`(true, `trust.json` 영속 저장) ·
/// `allowOnce`/`allowForRun`(false). `rememberForRun` 은 `write_permission_decision` 으로 전달한다.
pub fn write_permission_response(
    control_file: &Path,
    request_id: &str,
    approved: bool,
    reason: &str,
    remember: bool,
) -> std::io::Result<()> {
    write_permission_decision(control_file, request_id, approved, reason, remember, false)
}

/// 승인 응답 + 이번 실행 동안 허용(`rememberForRun`) 전달.
///
/// - `remember`: `allowAlways` — 디스크 `trust.json` 에 영구 기억.
/// - `remember_for_run`: `allowForRun` — 엔진 프로세스 메모리에만 기억(디스크 저장 없음).
pub fn write_permission_decision(
    control_file: &Path,
    request_id: &str,
    approved: bool,
    reason: &str,
    remember: bool,
    remember_for_run: bool,
) -> std::io::Result<()> {
    let mut entry = json!({
        "kind": "permission",
        "requestId": request_id,
        "approved": approved,
        "reason": reason,
        "remember": remember,
    });
    if remember_for_run {
        entry["rememberForRun"] = json!(true);
    }
    write_json(control_file, json!({ "responses": [entry] }))
}

/// 질문 응답 — 원본 `WriteQuestionResponse`.
pub fn write_question_response(
    control_file: &Path,
    question_id: &str,
    answer: &str,
) -> std::io::Result<()> {
    write_json(
        control_file,
        json!({
            "responses": [ {
                "kind": "question",
                "questionId": question_id,
                "answer": answer,
            } ]
        }),
    )
}

/// 실행 시작 직전에 낡은 파일을 지운다 — 원본 `ClearStale`.
pub fn clear_stale(control_file: &Path) {
    clear_written_before(control_file, None);
}

/// 엔진이 시작할 때 이전 실행의 조종을 지운다. 엔진이 뜨는 동안 사용자가 보낸 것(`지금 반영`)은 남긴다 —
/// 이 프로세스가 생긴 뒤에 쓰인 것이다.
pub fn clear_from_earlier_runs(control_file: &Path) {
    #[cfg(windows)]
    let started = crate::process_tree::started_at(std::process::id());
    #[cfg(not(windows))]
    let started = ENGINE_STARTED.get().copied();
    clear_written_before(control_file, started);
}

/// 엔진 `main` 의 첫 줄에서 적은 시각 — 프로세스가 생긴 시각을 바로 알 수 없는 macOS · Linux 에서 쓴다.
#[cfg(not(windows))]
static ENGINE_STARTED: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();

/// 엔진 `main` 이 맨 먼저 부른다.
pub fn note_engine_start() {
    // 파일 시각은 커널의 시계 눈금(몇 ms)만큼 이르게 적힌다.
    #[cfg(not(windows))]
    let _ = ENGINE_STARTED.set(std::time::SystemTime::now() - std::time::Duration::from_millis(20));
}

/// `time` 이 없으면 모두 지운다. 지금보다 뒤의 시각이 적힌 것(시계를 되돌렸다)도 이번 실행의 것이 아니다.
fn clear_written_before(control_file: &Path, time: Option<std::time::SystemTime>) {
    let latest = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let remove = |path: &Path| {
        let written = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
        if time.is_none_or(|time| written.is_none_or(|written| written < time || written > latest)) {
            let _ = std::fs::remove_file(path);
        }
    };
    remove(control_file);
    if let Ok(entries) = std::fs::read_dir(inbox_for(control_file)) {
        for e in entries.flatten() {
            remove(&e.path());
        }
    }
}

/// 시험이 형식을 글자 그대로 확인할 수 있도록 직렬화만 따로 뗀다 — 원본 `SerializePrompt`.
pub fn serialize_prompt(text: &str, mode: &str) -> String {
    json!({ "prompts": [ { "text": text, "mode": mode } ] }).to_string()
}

// ================================================================ notify 기반 ControlWatcher (plan/05 §3.3)

struct WatcherSlot {
    notify: std::sync::Arc<tokio::sync::Notify>,
    _watcher: Option<notify::RecommendedWatcher>,
    refs: usize,
}

fn watcher_registry() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, WatcherSlot>> {
    static REG: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, WatcherSlot>>> =
        std::sync::OnceLock::new();
    REG.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn normalize_watch_key(control_file: &Path) -> PathBuf {
    // B-6: 조종 파일은 보통 아직 없다. 파일 자체가 아니라 **부모 폴더**를 정규화하고 파일 이름을 붙여,
    // 파일이 생기기 전·후에 같은 키(Windows 의 verbatim 접두 포함 여부)가 나오게 한다.
    match (control_file.parent(), control_file.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => std::fs::canonicalize(parent)
            .map(|p| p.join(name))
            .unwrap_or_else(|_| control_file.to_path_buf()),
        _ => std::fs::canonicalize(control_file).unwrap_or_else(|_| control_file.to_path_buf()),
    }
}

/// `run_command` 수명 동안 조종 파일·`.inbox` 디렉터리의 OS 파일시스템 이벤트를 구독하는 가드.
/// 드롭 시 참조 카운트가 0이 되면 OS 워처 핸들을 즉시 해제한다.
pub struct ControlWatcherGuard {
    key: Option<PathBuf>,
}

impl Drop for ControlWatcherGuard {
    fn drop(&mut self) {
        let Some(ref key) = self.key else { return };
        if let Ok(mut reg) = watcher_registry().lock() {
            let remove = if let Some(slot) = reg.get_mut(key) {
                slot.refs = slot.refs.saturating_sub(1);
                slot.refs == 0
            } else {
                false
            };
            if remove {
                reg.remove(key);
            }
        }
    }
}

/// plan/05 §3.3: `control_file` 과 `.inbox` 디렉터리에 `notify` OS 이벤트 워처를 등록한다.
/// OS 워처 생성이 실패해도 `None` 폴백으로 기존 파일 프로토콜이 100% 동작한다.
pub fn register_watcher(control_file: &Path) -> ControlWatcherGuard {
    if control_file.as_os_str().is_empty() {
        return ControlWatcherGuard { key: None };
    }
    let inbox = inbox_for(control_file);
    let _ = std::fs::create_dir_all(&inbox);
    let key = normalize_watch_key(control_file);
    let mut reg = watcher_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = reg.get_mut(&key) {
        slot.refs = slot.refs.saturating_add(1);
        return ControlWatcherGuard { key: Some(key) };
    }
    let notifier = std::sync::Arc::new(tokio::sync::Notify::new());
    let notifier_cb = std::sync::Arc::clone(&notifier);
    let watcher_opt = {
        use notify::Watcher;
        let mut w = notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            if res.is_ok() {
                notifier_cb.notify_waiters();
            }
        })
        .ok();
        if let Some(ref mut watcher) = w {
            let _ = watcher.watch(&inbox, notify::RecursiveMode::NonRecursive);
            if let Some(parent) = control_file.parent().filter(|p| !p.as_os_str().is_empty()) {
                let _ = watcher.watch(parent, notify::RecursiveMode::NonRecursive);
            }
        }
        w
    };
    reg.insert(
        key.clone(),
        WatcherSlot {
            notify: notifier,
            _watcher: watcher_opt,
            refs: 1,
        },
    );
    ControlWatcherGuard { key: Some(key) }
}

/// 등록된 `ControlWatcher` 의 `Notify` 핸들을 돌려준다(없으면 `None`).
pub fn watcher_notify(control_file: &Path) -> Option<std::sync::Arc<tokio::sync::Notify>> {
    if control_file.as_os_str().is_empty() {
        return None;
    }
    let key = normalize_watch_key(control_file);
    let reg = watcher_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.get(&key).map(|s| std::sync::Arc::clone(&s.notify))
}

/// plan/05 §3.3: OS 파일 이벤트(`notify`)가 도착하면 즉시 깨어나고, 이벤트가 없거나 워처가
/// 비활성인 환경에서는 `fallback` 시간 뒤 깨어난다.
/// 반환: OS 이벤트로 깨어났으면 `true`, 타임아웃 폴백이면 `false`.
pub async fn wait_inbox_event(control_file: &Path, fallback: std::time::Duration) -> bool {
    let Some(notifier) = watcher_notify(control_file) else {
        tokio::time::sleep(fallback).await;
        return false;
    };
    let notified = notifier.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    // 등록 전에 이미 파일이 생겼을 수 있는 경합을 막기 위해 `notified` 핀 고정 뒤 한 번 확인.
    if !pending_message_files(control_file).is_empty() {
        return true;
    }
    tokio::time::timeout(fallback, notified).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_shape() {
        let s = serialize_prompt("hello", "queue");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["prompts"][0]["text"], "hello");
        assert_eq!(v["prompts"][0]["mode"], "queue");
    }

    #[test]
    fn normalize_mode() {
        assert_eq!(normalize_prompt_mode("inject"), "inject");
        assert_eq!(normalize_prompt_mode("abort-redirect"), "abort-redirect");
        assert_eq!(normalize_prompt_mode("bogus"), "queue");
        assert_eq!(normalize_prompt_mode(""), "queue");
    }

    #[test]
    fn stop_command() {
        assert!(is_stop_command("/cancel"));
        assert!(is_stop_command("CANCEL"));
        assert!(!is_stop_command("cancel me"));
        assert!(!is_stop_command(""));
    }

    #[test]
    fn inbox_name() {
        let p = PathBuf::from("/tmp/vs2022-control.json");
        assert_eq!(inbox_for(&p), PathBuf::from("/tmp/vs2022-control.inbox"));
    }

    /// BUG-002 회귀 — `remember` 가 응답에 실려야 엔진이 allowOnce 를 기억하지 않는다.
    #[test]
    fn permission_response_carries_remember() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-remember-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        write_permission_response(&ctrl, "req-1", true, "note", false).unwrap();
        let file = std::fs::read_dir(inbox_for(&ctrl))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .next()
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["responses"][0]["remember"], false);
        assert_eq!(v["responses"][0]["approved"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_decision_separates_remember_and_remember_for_run() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-dec-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        let read_only_one = || {
            let inbox = inbox_for(&ctrl);
            let file = std::fs::read_dir(&inbox)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .next()
                .unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let _ = std::fs::remove_file(&file);
            v
        };

        // allowOnce -> remember=false, rememberForRun absent
        write_permission_decision(&ctrl, "req-once", true, "once", false, false).unwrap();
        let v_once = read_only_one();
        assert_eq!(v_once["responses"][0]["approved"], true);
        assert_eq!(v_once["responses"][0]["remember"], false);
        assert!(v_once["responses"][0].get("rememberForRun").is_none());

        // allowForRun -> remember=false, rememberForRun=true
        write_permission_decision(&ctrl, "req-run", true, "run", false, true).unwrap();
        let v_run = read_only_one();
        assert_eq!(v_run["responses"][0]["approved"], true);
        assert_eq!(v_run["responses"][0]["remember"], false);
        assert_eq!(v_run["responses"][0]["rememberForRun"], true);

        // allowAlways -> remember=true, rememberForRun absent
        write_permission_decision(&ctrl, "req-always", true, "always", true, false).unwrap();
        let v_always = read_only_one();
        assert_eq!(v_always["responses"][0]["approved"], true);
        assert_eq!(v_always["responses"][0]["remember"], true);
        assert!(v_always["responses"][0].get("rememberForRun").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_read_back() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        write_prompt(&ctrl, "hi", "queue").unwrap();
        let inbox = inbox_for(&ctrl);
        let files: Vec<_> = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 1);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
        assert_eq!(v["prompts"][0]["text"], "hi");
        clear_stale(&ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 엔진이 뜨는 동안 보낸 "지금 반영" 이 이전 실행의 것과 함께 지워지지 않는다.
    #[cfg(windows)]
    #[test]
    fn a_message_sent_while_the_engine_starts_is_kept() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-start-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctrl = dir.join("control.json");
        write_prompt(&ctrl, "이전 실행", "queue").unwrap();
        std::fs::write(&ctrl, "{}").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 3600);
        for path in pending_message_files(&ctrl).into_iter().chain([ctrl.clone()]) {
            std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(old).unwrap();
        }
        write_prompt(&ctrl, "뜨는 동안", "steer").unwrap();
        clear_from_earlier_runs(&ctrl);
        let left = pending_message_files(&ctrl);
        assert_eq!(left.len(), 1);
        assert!(std::fs::read_to_string(&left[0]).unwrap().contains("뜨는 동안"));
        clear_stale(&ctrl);
        assert!(pending_message_files(&ctrl).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-3(실행 QA 4차): `--queue-control-file` 경로 자체에 쓴 메시지도 읽는다 — inbox 다음 순서.
    #[test]
    fn rc3_plain_control_file_is_a_pending_message_and_an_abort_there_is_seen() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-plain-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctrl = dir.join("control.json");
        assert!(pending_message_files(&ctrl).is_empty());
        assert!(!has_pending_abort(&ctrl));
        write_prompt(&ctrl, "via inbox", "queue").unwrap();
        std::fs::write(&ctrl, r#"{"prompts":[{"text":"","mode":"abort-redirect"}]}"#).unwrap();
        let files = pending_message_files(&ctrl);
        assert_eq!(files.len(), 2);
        assert_eq!(files.last().unwrap(), &ctrl, "the plain file comes after the inbox files");
        assert!(has_pending_abort(&ctrl), "an abort written to the documented path must be seen");
        assert!(ctrl.exists(), "has_pending_abort must not consume anything");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_prompt_with_id_preserves_client_id() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-id-{}", uuid::Uuid::new_v4()));
        let ctrl = dir.join("control.json");
        write_prompt_with_id(&ctrl, "run now", "abort-redirect", Some("p-abc-1")).unwrap();
        let inbox = inbox_for(&ctrl);
        let files: Vec<_> = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 1);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
        assert_eq!(v["prompts"][0]["text"], "run now");
        assert_eq!(v["prompts"][0]["mode"], "abort-redirect");
        assert_eq!(v["prompts"][0]["clientId"], "p-abc-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn control_watcher_wakes_immediately_on_inbox_write() {
        let dir = std::env::temp_dir().join(format!("connect-rust-ctrl-watch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctrl = dir.join("control.json");
        let _guard = register_watcher(&ctrl);

        let ctrl_writer = ctrl.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let _ = write_abort(&ctrl_writer);
        });

        let started = std::time::Instant::now();
        let woke = wait_inbox_event(&ctrl, std::time::Duration::from_secs(3)).await;
        let elapsed = started.elapsed();
        assert!(woke, "ControlWatcher must wake via notify event before fallback");
        assert!(elapsed < std::time::Duration::from_millis(800), "expected fast wakeup, took {elapsed:?}");
        assert!(has_pending_abort(&ctrl));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
