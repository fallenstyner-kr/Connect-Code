//! 데스크톱 제어 호스트 쪽 — plan_skydive P2c.
//!
//! 엔진이 화면·입력을 다루는 동안 이 호스트가 맡는 일:
//!   1. 승인 카드의 대상 창(`targetHwnd`)을 기억했다가, 사용자가 허용하면 그 창을 앞으로 되돌린다.
//!      카드를 누르려고 호스트 창이 앞으로 와 있으므로, 엔진이 입력을 보내기 전에 포커스를 돌려줘야 한다 (ASK-10).
//!   2. 화면 제어 중에는 호스트 창을 화면 캡처에서 뺀다(`WDA_EXCLUDEFROMCAPTURE`) — 모델이 Connect Code 자신을 보지 않게.
//!   3. 화면 제어 중에는 어디서든 `Esc` **두 번**(또는 길게 누르기)이 실행 전체를 멈춘다 (P4-4). 엔진의 감시와 따로 도는
//!      예비 장치다 — 엔진이 멈춰 있어도 동작한다. Connect Code 가 보낸 키는 표시(`CONNECT_INPUT_TAG`)로 가려 무시하고,
//!      키는 삼키지 않는다(다른 앱도 Esc 를 그대로 받는다). `Esc` 한 번은 여기서는 아무 일도 하지 않는다.
//!
//! 윈도우 호출은 모두 이 파일에 있다. 다른 OS 에서는 아무 일도 하지 않는다.
use connect_engine::desktop::interrupt::{KillSwitch, CONNECT_INPUT_TAG, VK_ESCAPE};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 카드 요청 id → 대상 창. 카드가 풀리면(허용·거부·실행 끝) 지운다.
#[derive(Default)]
pub struct DesktopControl {
    targets: Mutex<HashMap<String, isize>>,
    session: Mutex<Option<SessionGuard>>,
}

impl DesktopControl {
    pub fn new() -> Arc<Self> {
        Arc::new(DesktopControl::default())
    }

    /// 엔진 출력 한 줄이 데스크톱 입력 카드면 (요청 id → 대상 창) 을 기억한다.
    pub fn remember_from_line(&self, line: &str) {
        if let Some((id, hwnd)) = parse_target(line) {
            self.targets.lock().unwrap_or_else(|e| e.into_inner()).insert(id, hwnd);
        }
    }

    /// 이 요청 id 의 대상 창을 꺼낸다(한 번만).
    pub fn take_target(&self, request_id: &str) -> Option<isize> {
        self.targets.lock().unwrap_or_else(|e| e.into_inner()).remove(request_id)
    }

    /// 실행이 끝나거나 중지되면 남은 카드 기억을 모두 버린다.
    pub fn clear_targets(&self) {
        self.targets.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// 화면 응답(`permissionDecision`)을 조종 파일에 쓰기 직전 — 허용이면 대상 창을 앞으로 되돌린다.
    /// 거부·중지면 기억만 버린다. 호스트 자신의 창은 건드리지 않는다.
    pub fn before_reply(&self, message: &Value) {
        if message["type"] != "permissionDecision" {
            return;
        }
        let Some(id) = message["requestId"].as_str() else { return };
        let Some(hwnd) = self.take_target(id) else { return };
        if matches!(message["decision"].as_str(), Some("allowOnce" | "allowForRun" | "allowAlways")) {
            restore_foreground(hwnd);
        }
    }

    /// 엔진의 `desktopSession` 줄 — 켜면 호스트 창을 캡처에서 빼고 Esc 감시를 시작, 끄면 되돌린다.
    /// `on_esc` 는 `Esc` 두 번(비상 정지)일 때 별도 스레드에서 불린다.
    pub fn set_session(&self, active: bool, host_hwnd: isize, on_esc: Arc<dyn Fn() + Send + Sync>) {
        let mut slot = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if active {
            if slot.is_none() {
                *slot = Some(SessionGuard::start(host_hwnd, on_esc));
            }
        } else {
            // 드롭이 캡처 제외와 훅을 풀어 준다.
            *slot = None;
        }
    }

    /// 엔진이 끝났을 때 — 표시를 켜 둔 채 남지 않게 한다.
    pub fn end_session(&self) {
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.clear_targets();
    }

    pub fn session_active(&self) -> bool {
        self.session.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
}

/// `permissionRequest` 줄에서 (requestId, targetHwnd) 를 읽는다. 데스크톱 카드가 아니면 `None`.
pub fn parse_target(line: &str) -> Option<(String, isize)> {
    if !line.contains("\"targetHwnd\"") {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    if value["type"] != "permissionRequest" {
        return None;
    }
    let request = &value["request"];
    let id = request["requestId"].as_str()?.to_string();
    let hwnd = request["desktop"]["targetHwnd"].as_i64()? as isize;
    (hwnd != 0).then_some((id, hwnd))
}

/// 엔진 출력 한 줄이 `desktopSession` 이면 그 값.
pub fn parse_session(line: &str) -> Option<bool> {
    if !line.contains("\"desktopSession\"") {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    (value["type"] == "desktopSession").then(|| value["active"].as_bool().unwrap_or(false))
}

/// 이 엔진 출력 뒤에 화면 표시(P4-1)를 어떻게 할지 — `Some(Some(자료))` 는 새로 그리기, `Some(None)` 은 지우기.
/// 다음 실행의 시작과 비상 정지에서 지운다(실행이 끝난 뒤에는 사용자가 볼 수 있게 남긴다).
pub fn marks_after(line: &str) -> Option<Option<Value>> {
    if !["desktopMark", "streamStart", "desktopEmergencyStop"].iter().any(|t| line.contains(t)) {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    match value["type"].as_str()? {
        "desktopMark" => Some(Some(value)),
        "streamStart" | "desktopEmergencyStop" => Some(None),
        _ => None,
    }
}

/// 접기(P4-7)를 켠 화면 제어에서, 이 엔진 출력 뒤에 창이 접혀 있어야 하는가. `None` 이면 그대로 둔다.
/// 답해야 하는 카드 · 질문이 오면 펼친다(카드를 못 보면 승인할 수 없다).
pub fn fold_after(line: &str, folding: &mut bool) -> Option<bool> {
    const TYPES: [&str; 7] = [
        "desktopSession",
        "permissionRequest",
        "userQuestion",
        "permissionResolved",
        "userQuestionCanceled",
        "desktopEmergencyStop",
        "streamEnd",
    ];
    if !TYPES.iter().any(|t| line.contains(t)) {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    let kind = value["type"].as_str()?;
    if kind == "desktopSession" {
        *folding = value["active"] == true && value["fold"] == true;
        return Some(*folding);
    }
    if !*folding {
        return None;
    }
    match kind {
        "permissionRequest" | "userQuestion" => Some(false),
        "permissionResolved" | "userQuestionCanceled" => Some(true),
        "desktopEmergencyStop" | "streamEnd" => {
            *folding = false;
            Some(false)
        }
        _ => None,
    }
}

/// 엔진 출력 한 줄이 비상 정지 알림인가.
pub fn is_emergency_stop(line: &str) -> bool {
    line.contains("\"desktopEmergencyStop\"")
        && serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "desktopEmergencyStop")
}

/// 화면 제어 중 유지하는 것들 — 드롭하면 모두 풀린다.
struct SessionGuard {
    host_hwnd: isize,
    excluded: bool,
    hook: Option<EscHook>,
}

impl SessionGuard {
    fn start(host_hwnd: isize, on_esc: Arc<dyn Fn() + Send + Sync>) -> Self {
        let excluded = host_hwnd != 0 && platform::set_capture_exclusion(host_hwnd, true);
        SessionGuard { host_hwnd, excluded, hook: EscHook::start(on_esc) }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if self.excluded {
            platform::set_capture_exclusion(self.host_hwnd, false);
        }
        drop(self.hook.take());
    }
}

/// 전역 물리 Esc 감시 스레드.
struct EscHook {
    thread_id: u32,
    stopped: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl EscHook {
    fn start(on_esc: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<u32>>();
        let flag = stopped.clone();
        // 지난 세션에서 본 첫 번째 `Esc` 가 이번 세션의 두 번째로 이어지지 않게 한다.
        *ESC_SWITCH.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let join = std::thread::Builder::new()
            .name("desktop-esc-hook".into())
            .spawn(move || platform::run_esc_hook(on_esc, flag, ready_tx))
            .ok()?;
        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Some(thread_id)) => Some(EscHook { thread_id, stopped, join: Some(join) }),
            _ => {
                stopped.store(true, Ordering::SeqCst);
                // 시간 초과 직전에 스레드가 "준비됨" 을 보내고 `stopped` 를 보기 전이었다면, 스레드는 이미 훅을 걸고 메시지 루프에 있다 —
                // 아무도 끝내 주지 않으면 전역 키보드 훅이 호스트가 사는 동안 남는다. 보낸 응답이 있으면 거두어 끝낸다(plan/41 Q-35).
                if let Ok(Some(thread_id)) = ready_rx.try_recv() {
                    platform::quit_thread(thread_id);
                    let _ = join.join();
                }
                None
            }
        }
    }
}

impl Drop for EscHook {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        platform::quit_thread(self.thread_id);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// 중지 처리를 한 번에 하나만 돌린다 — Esc 를 누르고 있으면 키 반복이 훅 콜백을 계속 부르는데,
/// 그때마다 스레드를 만들면 스레드가 쌓이고 생성 실패는 훅 경계에서 패닉이 된다.
///
/// 문은 **닫힌 시각**(ms, 0 = 열림)을 들고 있다. 중지 함수가 영원히 끝나지 않아도(파일·락 정지) 물리 Esc 가
/// 호스트가 사는 동안 영구히 죽지 않도록, `GATE_STUCK_MS` 가 지나면 다음 Esc 가 문을 다시 연다.
struct EscGate(AtomicU64);

/// 이만큼 닫혀 있으면 멈춘 것으로 보고 새 Esc 를 받는다 — 중지는 최대 2초 대기라 정상은 이보다 훨씬 짧다.
const GATE_STUCK_MS: u64 = 30_000;

impl EscGate {
    const fn new() -> Self {
        EscGate(AtomicU64::new(0))
    }

    /// 처리 중이 아니면 들어간다(`true`). 이미 처리 중이면 이번 키는 버린다(`false`).
    fn try_enter(&self) -> bool {
        self.try_enter_at(monotonic_ms())
    }

    /// `now` 는 1 이상이어야 한다(0 은 "열림"을 뜻한다).
    fn try_enter_at(&self, now: u64) -> bool {
        let mut current = self.0.load(Ordering::SeqCst);
        loop {
            if current != 0 && now.saturating_sub(current) < GATE_STUCK_MS {
                return false;
            }
            match self.0.compare_exchange(current, now.max(1), Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(seen) => current = seen,
            }
        }
    }

    fn leave(&self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

/// 프로세스가 시작한 뒤 흐른 ms + 1 (항상 1 이상).
fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// 문에 들어온 동안 쥐는 표 — 드롭하면(패닉으로 풀리는 경우 포함) 문을 연다.
struct GateLease<'a>(&'a EscGate);

impl Drop for GateLease<'_> {
    fn drop(&mut self) {
        self.0.leave();
    }
}

/// 중지 함수를 돌리고 문을 반드시 연다 — 함수가 패닉해도 다음 Esc 가 막히지 않는다.
fn run_stop_guarded(gate: &EscGate, stop: impl FnOnce()) {
    let _lease = GateLease(gate);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop));
}

static ESC_GATE: EscGate = EscGate::new();
static ESC_SWITCH: Mutex<Option<KillSwitch>> = Mutex::new(None);

/// 훅이 본 키 하나 — 비상 정지 조건이 되면 `true`. 자기가 보낸 키와 `Esc` 가 아닌 키는 보지 않는다.
fn esc_event(switch: &mut KillSwitch, vk: u32, down: bool, extra_info: usize, at_ms: u64) -> bool {
    vk == VK_ESCAPE && extra_info != CONNECT_INPUT_TAG && switch.escape(down, at_ms)
}

/// 비상 정지 처리를 별도 스레드에서 돌린다 — 이미 처리 중이면 버린다. 훅 콜백(시간 제한 있음)에서 불러도 된다.
pub fn spawn_stop(stop: impl FnOnce() + Send + 'static) {
    if !ESC_GATE.try_enter() {
        return;
    }
    // 스레드를 못 만들어도 패닉하지 않는다(`extern "system"` 경계에서 불린다).
    let spawned = std::thread::Builder::new()
        .name("desktop-esc-stop".into())
        .spawn(move || run_stop_guarded(&ESC_GATE, stop));
    if spawned.is_err() {
        ESC_GATE.leave();
    }
}

/// 덧씌움 창(P4-1)을 `(x, y, 너비, 높이)` 물리 픽셀에 초점 없이 띄운다. 캡처에서 뺄 수 없으면 띄우지 않고 `false`.
pub fn present_overlay(hwnd: isize, rect: (i32, i32, i32, i32)) -> bool {
    platform::present_overlay(hwnd, rect)
}

/// 승인 직후 대상 창을 앞으로 — 호스트 자신의 창이면 건드리지 않는다.
pub fn restore_foreground(hwnd: isize) {
    platform::restore_foreground(hwnd);
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};

    type Hwnd = isize;

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn GetForegroundWindow() -> Hwnd;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn AttachThreadInput(from: u32, to: u32, attach: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn SetWindowDisplayAffinity(hwnd: Hwnd, affinity: u32) -> i32;
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
        fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
        fn SetWindowsHookExW(id: i32, proc_: unsafe extern "system" fn(i32, usize, isize) -> isize, module: isize, thread: u32) -> isize;
        fn UnhookWindowsHookEx(hook: isize) -> i32;
        fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    const SW_RESTORE: i32 = 9;
    const WM_QUIT: u32 = 0x0012;
    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYUP: usize = 0x0105;
    const WDA_NONE: u32 = 0;
    const WDA_MONITOR: u32 = 0x01;
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;

    /// 훅 콜백이 쓰는 전역 — 훅 스레드는 한 번에 하나만 돈다.
    static ESC_SINK: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

    pub fn restore_foreground(hwnd: Hwnd) {
        // SAFETY: 창 핸들은 검사만 하고(`IsWindow`), 나머지 호출은 값 인자뿐이다. 읽기 전용 지역 변수를 쓴다.
        unsafe {
            if hwnd == 0 || IsWindow(hwnd) == 0 {
                return;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == GetCurrentProcessId() {
                return;
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd {
                return;
            }
            // 윈도우가 전경 전환을 거절했다(눈에 보이는 입력 없이 응답이 들어온 경우 등) —
            // 지금 전경 창의 입력 큐에 잠깐 붙어서 다시 시도한다. 키 입력은 보내지 않는다(메뉴 줄이 열리는 부작용).
            let fg = GetForegroundWindow();
            let fg_thread = if fg == 0 { 0 } else { GetWindowThreadProcessId(fg, std::ptr::null_mut()) };
            let me = GetCurrentThreadId();
            let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            if attached {
                AttachThreadInput(me, fg_thread, 0);
            }
        }
    }

    const GWL_EXSTYLE: i32 = -20;
    const GWLP_HWNDPARENT: i32 = -8;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const HWND_TOPMOST: Hwnd = -1;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;

    pub fn present_overlay(hwnd: Hwnd, rect: (i32, i32, i32, i32)) -> bool {
        // SAFETY: 값 인자만 쓴다. `hwnd` 는 방금 만든 자기 창이다.
        unsafe {
            // `WDA_MONITOR`(구형)는 캡처에 검게 찍히므로 여기서는 쓰지 않는다.
            if hwnd == 0 || SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
                return false;
            }
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW);
            // 등록 전에 종료 신호 가드가 소유자를 붙였을 수 있다.
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
            let place = || SetWindowPos(hwnd, HWND_TOPMOST, rect.0, rect.1, rect.2, rect.3, SWP_NOACTIVATE | SWP_SHOWWINDOW) != 0;
            // 배율이 다른 모니터로 옮기면 첫 배치 뒤에 크기가 다시 조정된다 — 한 번 더 놓는다.
            place() && place()
        }
    }

    /// 창을 화면 캡처에서 뺀다(`on`) 또는 되돌린다. 성공 여부. 구형 Windows 는 `WDA_MONITOR` 로 물러선다.
    pub fn set_capture_exclusion(hwnd: Hwnd, on: bool) -> bool {
        // SAFETY: 값 인자만 쓴다.
        unsafe {
            if !on {
                return SetWindowDisplayAffinity(hwnd, WDA_NONE) != 0;
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 || SetWindowDisplayAffinity(hwnd, WDA_MONITOR) != 0
        }
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        let down = wparam == WM_KEYDOWN || wparam == WM_SYSKEYDOWN;
        if code >= 0 && (down || wparam == WM_KEYUP || wparam == WM_SYSKEYUP) && lparam != 0 {
            // SAFETY: `code >= 0` 이면 `lparam` 은 시스템이 넘긴 유효한 `KBDLLHOOKSTRUCT` 를 가리킨다.
            let info = &*(lparam as *const KbdLlHookStruct);
            let stop = {
                let mut slot = super::ESC_SWITCH.lock().unwrap_or_else(|e| e.into_inner());
                let switch = slot.get_or_insert_with(Default::default);
                super::esc_event(switch, info.vk_code, down, info.extra_info, super::monotonic_ms())
            };
            if stop {
                if let Some(sink) = ESC_SINK.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    super::spawn_stop(move || sink());
                }
            }
        }
        // 키는 절대 삼키지 않는다.
        CallNextHookEx(0, code, wparam, lparam)
    }

    /// 훅 스레드 본체 — 훅을 걸고 메시지 루프를 돈다. `ready` 로 스레드 id 를 알린다(실패하면 `None`).
    pub fn run_esc_hook(on_esc: Arc<dyn Fn() + Send + Sync>, stopped: Arc<AtomicBool>, ready: Sender<Option<u32>>) {
        // SAFETY: 이 스레드가 훅과 메시지 큐를 소유한다. 훅 콜백은 위 `keyboard_proc` 이고 모듈 핸들은 NULL 이름의 현재 모듈이다.
        unsafe {
            // 메시지 큐를 먼저 만든다(`PostThreadMessageW` 가 닿도록).
            let mut msg = Msg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt_x: 0, pt_y: 0 };
            PeekMessageW(&mut msg, 0, 0, 0, 0);
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc, GetModuleHandleW(std::ptr::null()), 0);
            if hook == 0 {
                let _ = ready.send(None);
                return;
            }
            // 준비 응답을 받을 쪽이 이미 포기했다면(2초 시간 초과) 아무도 이 스레드를 끝내 주지 않는다 — 훅을 풀고 바로 끝낸다.
            // 이때 전역 수신자(`ESC_SINK`)는 건드리지 않는다: 그 사이 새 세션이 자기 것을 걸었을 수 있다.
            if ready.send(Some(GetCurrentThreadId())).is_err() || stopped.load(Ordering::SeqCst) {
                UnhookWindowsHookEx(hook);
                return;
            }
            *ESC_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(on_esc);
            while !stopped.load(Ordering::SeqCst) {
                // `WM_QUIT` 이면 0, 오류면 -1.
                if GetMessageW(&mut msg, 0, 0, 0) <= 0 {
                    break;
                }
            }
            UnhookWindowsHookEx(hook);
            *ESC_SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub fn quit_thread(thread_id: u32) {
        // SAFETY: 값 인자뿐이다. 이미 끝난 스레드면 실패하고 아무 일도 없다.
        unsafe {
            PostThreadMessageW(thread_id, WM_QUIT, 0, 0);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::Sender;
    use std::sync::Arc;

    pub fn restore_foreground(_hwnd: isize) {}
    pub fn present_overlay(_hwnd: isize, _rect: (i32, i32, i32, i32)) -> bool {
        false
    }
    pub fn set_capture_exclusion(_hwnd: isize, _on: bool) -> bool {
        false
    }
    pub fn run_esc_hook(_on_esc: Arc<dyn Fn() + Send + Sync>, _stopped: Arc<AtomicBool>, ready: Sender<Option<u32>>) {
        let _ = ready.send(None);
    }
    pub fn quit_thread(_thread_id: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card_line(id: &str, hwnd: i64) -> String {
        json!({ "type": "permissionRequest", "request": { "requestId": id, "desktop": { "targetHwnd": hwnd } } }).to_string()
    }

    #[test]
    fn parse_target_reads_only_desktop_cards() {
        assert_eq!(parse_target(&card_line("r1", 4242)), Some(("r1".to_string(), 4242)));
        let ordinary = json!({ "type": "permissionRequest", "request": { "requestId": "r2" } }).to_string();
        assert_eq!(parse_target(&ordinary), None);
        assert_eq!(parse_target(&card_line("r3", 0)), None, "창이 없으면 되돌릴 것도 없다");
        assert_eq!(parse_target("not json {\"targetHwnd\""), None);
        let other_type = json!({ "type": "toolStart", "request": { "requestId": "r4", "desktop": { "targetHwnd": 7 } } }).to_string();
        assert_eq!(parse_target(&other_type), None);
    }

    #[test]
    fn only_a_double_escape_from_elsewhere_stops_the_run() {
        let mut switch = KillSwitch::default();
        let tap = |s: &mut KillSwitch, tag: usize, at: u64| {
            let hit = esc_event(s, VK_ESCAPE, true, tag, at);
            esc_event(s, VK_ESCAPE, false, tag, at + 10);
            hit
        };
        assert!(!tap(&mut switch, 0, 0), "한 번은 멈추지 않는다");
        assert!(!tap(&mut switch, 0, 2_000), "1초를 넘긴 두 번은 따로 센다");
        assert!(tap(&mut switch, 0, 2_300), "1초 안의 두 번은 멈춘다");
        assert!(!tap(&mut switch, CONNECT_INPUT_TAG, 5_000));
        assert!(!tap(&mut switch, CONNECT_INPUT_TAG, 5_100), "자기가 보낸 키는 세지 않는다");
        assert!(!esc_event(&mut switch, 0x41, true, 0, 6_000), "다른 키는 보지 않는다");
    }

    #[test]
    fn esc_gate_lets_only_one_stop_run_at_a_time() {
        let gate = EscGate::new();
        assert!(gate.try_enter(), "첫 Esc 는 처리한다");
        assert!(!gate.try_enter(), "처리 중에 오는 키 반복은 버린다");
        assert!(!gate.try_enter());
        gate.leave();
        assert!(gate.try_enter(), "끝나면 다음 Esc 를 받는다");
    }

    #[test]
    fn esc_gate_reopens_after_a_panicking_stop() {
        let gate = EscGate::new();
        assert!(gate.try_enter());
        run_stop_guarded(&gate, || panic!("중지 함수가 패닉"));
        assert!(gate.try_enter(), "패닉해도 문은 열린다 — 다음 Esc 가 먹는다");
    }

    #[test]
    fn esc_gate_reopens_when_a_stop_never_finishes() {
        let gate = EscGate::new();
        assert!(gate.try_enter_at(1_000));
        assert!(!gate.try_enter_at(1_000 + GATE_STUCK_MS - 1), "아직 처리 중으로 본다");
        assert!(gate.try_enter_at(1_000 + GATE_STUCK_MS), "멈춘 것으로 보고 새 Esc 를 받는다");
        assert!(!gate.try_enter_at(1_000 + GATE_STUCK_MS + 5), "새로 닫은 문은 다시 닫혀 있다");
    }

    #[test]
    fn esc_gate_runs_the_stop_once_and_releases() {
        let gate = EscGate::new();
        assert!(gate.try_enter());
        let mut ran = 0;
        run_stop_guarded(&gate, || ran += 1);
        assert_eq!(ran, 1);
        assert!(gate.try_enter());
    }

    #[test]
    fn parse_session_reads_both_states() {
        assert_eq!(parse_session(r#"{"active":true,"type":"desktopSession"}"#), Some(true));
        assert_eq!(parse_session(r#"{"type":"desktopSession","active":false}"#), Some(false));
        assert_eq!(parse_session(r#"{"type":"streamStart"}"#), None);
        assert_eq!(parse_session("garbage desktopSession"), None);
        assert!(is_emergency_stop(r#"{"type":"desktopEmergencyStop","hooksLost":false}"#));
        assert!(!is_emergency_stop(r#"{"type":"streamDelta","text":"\"desktopEmergencyStop\""}"#), "본문에 적힌 글자는 알림이 아니다");
    }

    #[test]
    fn marks_are_drawn_and_cleared_by_message_type_only() {
        let drawn = marks_after(r#"{"type":"desktopMark","marks":[]}"#).flatten().expect("그리기");
        assert_eq!(drawn["type"], "desktopMark");
        assert_eq!(marks_after(r#"{"type":"streamStart"}"#), Some(None));
        assert_eq!(marks_after(r#"{"type":"desktopEmergencyStop"}"#), Some(None));
        assert_eq!(marks_after(r#"{"type":"streamDelta","text":"desktopMark"}"#), None);
        assert_eq!(marks_after(r#"{"type":"streamEnd"}"#), None, "끝난 뒤에는 남긴다");
    }

    #[test]
    fn the_window_folds_only_when_asked_and_opens_for_every_card() {
        let mut folding = false;
        assert_eq!(fold_after(r#"{"type":"permissionRequest"}"#, &mut folding), None);
        assert_eq!(fold_after(r#"{"type":"desktopSession","active":true}"#, &mut folding), Some(false), "설정이 꺼져 있으면 접지 않는다");
        assert_eq!(fold_after(r#"{"type":"desktopSession","active":true,"fold":true}"#, &mut folding), Some(true));
        assert_eq!(fold_after(r#"{"type":"streamDelta","text":"streamEnd"}"#, &mut folding), None, "본문의 글자는 신호가 아니다");
        assert_eq!(fold_after(r#"{"type":"permissionRequest"}"#, &mut folding), Some(false));
        assert_eq!(fold_after(r#"{"type":"permissionResolved"}"#, &mut folding), Some(true));
        assert_eq!(fold_after(r#"{"type":"userQuestion"}"#, &mut folding), Some(false));
        assert_eq!(fold_after(r#"{"type":"streamEnd"}"#, &mut folding), Some(false));
        assert_eq!(fold_after(r#"{"type":"permissionResolved"}"#, &mut folding), None, "끝난 뒤에는 다시 접지 않는다");
    }

    #[test]
    fn targets_are_taken_once_and_cleared() {
        let ctl = DesktopControl::new();
        ctl.remember_from_line(&card_line("a", 11));
        ctl.remember_from_line(&card_line("b", 22));
        assert_eq!(ctl.take_target("a"), Some(11));
        assert_eq!(ctl.take_target("a"), None, "한 번만");
        ctl.clear_targets();
        assert_eq!(ctl.take_target("b"), None);
    }

    #[test]
    fn a_denial_forgets_the_target_without_restoring() {
        // 거부는 창을 건드리지 않고 기억만 버린다 — 호스트 창 핸들이 아닌 임의 값이라 복원 호출이 일어나면 해롭지 않지만
        // 여기서는 기억이 사라졌는지만 본다.
        let ctl = DesktopControl::new();
        ctl.remember_from_line(&card_line("d", 999_999));
        ctl.before_reply(&json!({ "type": "permissionDecision", "requestId": "d", "decision": "deny" }));
        assert_eq!(ctl.take_target("d"), None);
        // 데스크톱 카드가 아닌 응답은 아무것도 건드리지 않는다.
        ctl.remember_from_line(&card_line("e", 5));
        ctl.before_reply(&json!({ "type": "userQuestionDecision", "requestId": "e" }));
        assert_eq!(ctl.take_target("e"), Some(5));
    }

    #[test]
    fn session_can_start_and_end_without_a_window_and_never_leaks_the_hook() {
        let ctl = DesktopControl::new();
        let fired = Arc::new(AtomicBool::new(false));
        let flag = fired.clone();
        ctl.set_session(true, 0, Arc::new(move || flag.store(true, Ordering::SeqCst)));
        // 시험에서는 물리 Esc 를 누르지 않는다. 훅이 설치됐다가 정상적으로 풀리는지만 본다.
        ctl.set_session(false, 0, Arc::new(|| {}));
        assert!(!ctl.session_active());
        assert!(!fired.load(Ordering::SeqCst), "자동 시험은 키를 보내지 않는다");
        // 두 번째 시작도 정상이다(전역 슬롯이 정리됐다).
        ctl.set_session(true, 0, Arc::new(|| {}));
        assert!(ctl.session_active());
        ctl.end_session();
        assert!(!ctl.session_active());
    }
}
