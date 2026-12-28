//! UI Automation — 화면 점의 컨트롤 **이름·종류·상태**만 읽는다(P3). 값·입력한 글은 읽지 않는다.
//!
//! COM 호출은 전용 스레드 하나에서만 한다. 요청은 채널로 보내고 답은 `REPLY_TIMEOUT` 안에 받는다 — 느린 앱이
//! 엔진을 붙잡지 못하게 하는 장치다. 시간이 넘으면 `None` 이며, 호출하는 쪽은 그것을 "읽을 수 없음 → 묻는다"로 다룬다.
//!
//! 읽지 않는 것: `ValuePattern`·`TextPattern`(입력 칸의 내용), 비밀번호 칸·입력 칸·콤보·스피너·창 컨트롤 자체.
use crate::desktop::background::Invoked;
use crate::desktop::driver::{Control, FieldRead, FieldRef, Point, Rect, Role};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationInvokePattern, IUIAutomationTogglePattern, TreeScope_Descendants, UIA_InvokePatternId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapsePatternId, UIA_FrameworkIdPropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
};

/// 한 번의 읽기에 기다리는 상한.
const REPLY_TIMEOUT: Duration = Duration::from_millis(800);
/// 맨 안쪽 요소가 글자·그림이면 위로 올라가는 최대 단계 (버튼 글자·아이콘이 가장 안쪽일 수 있다).
const MAX_CLIMB: usize = 4;
/// 창 전체 읽기(P4-2)의 시간·개수 한도.
const MAP_TIMEOUT: Duration = Duration::from_millis(1500);
const MAP_SCAN: i32 = 3000;
const MAP_LIMIT: usize = 200;
const NAME_MAX_CHARS: usize = 96;

// UIA_CONTROLTYPE_ID 값 (UIAutomationClient.h).
const BUTTON: i32 = 50000;
const CHECK_BOX: i32 = 50002;
const HYPERLINK: i32 = 50005;
const IMAGE: i32 = 50006;
const MENU_ITEM: i32 = 50011;
const RADIO_BUTTON: i32 = 50013;
const TAB_ITEM: i32 = 50019;
const TEXT: i32 = 50020;
const LIST_ITEM: i32 = 50007;
const MENU: i32 = 50009;
/// 메뉴를 세거나 비밀번호 칸·점 아래 컨트롤을 찾을 때 훑는 요소 상한. 넘치면 "모름"이다.
const DEEP_SCAN: i32 = 20000;
/// 답을 기다리는 동안 중지를 확인하는 간격.
const STOP_POLL: Duration = Duration::from_millis(20);

// ─────────────────────────── 순수 규칙 (시험 대상) ───────────────────────────

/// 읽기 전에 알 수 있는 요소의 사실.
#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub pid: i32,
    pub self_pid: u32,
    pub enabled: bool,
    pub password: bool,
    pub offscreen: bool,
    pub control_type: i32,
    pub toggle_available: bool,
}

/// 이 요소를 읽어도 되는가 — 되면 그 종류. 입력 칸·콤보·스피너·창은 종류 매핑이 없으므로 자연히 `None` 이다.
pub fn accept(info: &Info) -> Option<Role> {
    if !usable(info) {
        return None;
    }
    role_of(info.control_type, info.toggle_available)
}

/// 자기 창·꺼진 것·비밀번호 칸·화면 밖이 아닌가.
fn usable(info: &Info) -> bool {
    info.pid > 0 && info.pid as u32 != info.self_pid && info.enabled && !info.password && !info.offscreen
}

pub fn role_of(control_type: i32, toggle_available: bool) -> Option<Role> {
    match control_type {
        BUTTON if toggle_available => Some(Role::Switch),
        BUTTON => Some(Role::Button),
        HYPERLINK => Some(Role::Link),
        CHECK_BOX => Some(Role::Checkbox),
        TAB_ITEM => Some(Role::Tab),
        RADIO_BUTTON => Some(Role::Radio),
        MENU_ITEM => Some(Role::MenuItem),
        _ => None,
    }
}

/// 누를 때만 후보로 넣는 목록 항목인가. XAML(UWP·WinUI) 항목은 창 메시지를 무시해 패턴으로만 눌린다.
/// 읽기·번호 표시·승인 카드 판정에는 쓰지 않고, 네이티브·웹 목록은 지금처럼 창 메시지를 쓴다.
pub fn presses_item(control_type: i32, framework: &str, invoke: bool, selection: bool) -> bool {
    control_type == LIST_ITEM && matches!(framework, "XAML" | "WinUI") && (invoke || selection)
}

/// 이름이 쓸 만한가 — 공백뿐이거나 96자를 넘으면 읽지 않은 것으로 친다(긴 글은 이름이 아니라 내용일 수 있다).
/// 제어문자·폭 없는 문자·양방향 제어문자가 섞인 이름도 읽지 않은 것으로 친다 — 위험 단어 판정을 빗겨 가거나
/// 카드 문구를 속이는 데 쓰일 수 있다. 읽지 않은 컨트롤은 카드로 묻는 쪽이라 안전한 방향이다.
pub fn name_ok(raw: &str) -> Option<String> {
    let name = raw.trim();
    let clean = !name.chars().any(|c| c.is_control() || crate::desktop::review::hides_in_a_name(c));
    (clean && !name.is_empty() && name.chars().count() <= NAME_MAX_CHARS).then(|| name.to_string())
}

/// `ToggleState`: 0 Off, 1 On, 2 Indeterminate.
pub fn state_from_toggle(state: i32) -> Option<bool> {
    match state {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// `ExpandCollapseState`: 0 Collapsed, 1 Expanded, 그 외(부분·잎)는 모른다.
pub fn state_from_expand(state: i32) -> Option<bool> {
    match state {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

// ─────────────────────────── COM 스레드 ───────────────────────────

enum Request {
    /// 창 안(가려져 있어도)에서 점을 덮는 컨트롤을 읽거나, `press` 가 있으면 한 번 실행한다.
    In { hwnd: isize, p: Point, press: Option<Press>, self_pid: u32, reply: Sender<Option<Inside>>, ticket: Ticket },
    Password { hwnd: isize, self_pid: u32, reply: Sender<Option<bool>>, ticket: Ticket },
    Map { hwnd: isize, self_pid: u32, reply: Sender<Option<Vec<Rect>>>, ticket: Ticket },
    Menus { hwnd: isize, reply: Sender<Option<usize>>, ticket: Ticket },
    ControlAt { x: i32, y: i32, self_pid: u32, reply: Sender<Option<Control>>, ticket: Ticket },
    Focus { hwnd_pid: u32, reply: Sender<Option<FieldRef>>, ticket: Ticket },
}

/// 누르기 요청 하나를 누가 차지했는가 — 누르기 직전의 작업 스레드와 기다리기를 그만두는 쪽 가운데 **먼저 잡은 쪽만** 이긴다.
/// 제한 시간이 지났거나 중지한 뒤에 뒤늦게 눌리지 않는다.
#[derive(Clone, Default)]
struct Press(Arc<AtomicBool>);

impl Press {
    fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }
}

/// 읽기 요청의 결과 — "아무것도 없다"와 "제때 못 읽었다"를 가른다.
#[derive(Debug, PartialEq, Eq)]
pub enum Read<T> {
    Got(T),
    /// UI Automation 이 답했지만 읽을 것이 없다(읽지 않는 종류·가려짐·다른 요소).
    Nothing,
    /// 답이 제때 오지 않았다.
    Timeout,
    /// 앞의 요청이 아직 끝나지 않아 보내지 않았다.
    Busy,
}

/// 처리 중인 요청 수 — UIA 스레드는 하나라서, 멈춘 앱에 걸린 요청 뒤로 다른 요청이 줄을 서면 낡은 요청이 쌓인다.
/// 하나라도 처리 중이면 새 요청은 줄을 서지 않고 바로 `Busy` 를 받는다.
pub struct InFlight(std::sync::atomic::AtomicUsize);

/// 처리 중 표 — 작업 스레드가 요청을 끝내거나 버릴 때(패닉 포함) 드롭되어 풀린다.
pub struct Ticket(&'static InFlight);

impl InFlight {
    pub const fn new() -> Self {
        InFlight(std::sync::atomic::AtomicUsize::new(0))
    }

    /// 처리 중인 요청이 없을 때만 표를 준다.
    pub fn try_begin(&'static self) -> Option<Ticket> {
        self.0
            .compare_exchange(0, 1, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
            .ok()
            .map(|_| Ticket(self))
    }

    pub fn busy(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) != 0
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        (self.0).0.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

static IN_FLIGHT: InFlight = InFlight::new();

/// 요청을 받는 작업 스레드 하나. 죽었으면(COM 실패·패닉) 다음 요청이 다시 만든다.
struct Worker<R> {
    tx: Mutex<Option<Sender<R>>>,
    start: fn() -> Option<Sender<R>>,
}

impl<R> Worker<R> {
    const fn new(start: fn() -> Option<Sender<R>>) -> Self {
        Worker { tx: Mutex::new(None), start }
    }

    fn send(&self, mut request: R) -> bool {
        let mut tx = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..2 {
            if tx.is_none() {
                *tx = (self.start)();
            }
            let Some(live) = tx.as_ref() else { return false };
            match live.send(request) {
                Ok(()) => return true,
                Err(back) => {
                    request = back.0;
                    *tx = None;
                }
            }
        }
        false
    }
}

static WORKER: Worker<Request> = Worker::new(start_worker);

/// 답을 보내기 **전에** 표를 푼다 — 답을 받자마자 온 다음 요청이 거짓으로 `Busy` 를 받지 않게.
fn answer<T>(ticket: Ticket, reply: &Sender<T>, value: T) {
    drop(ticket);
    let _ = reply.send(value);
}

fn start_worker() -> Option<Sender<Request>> {
    let (tx, rx) = channel::<Request>();
    let spawned = std::thread::Builder::new().name("desktop-uia".into()).spawn(move || {
        // SAFETY: 이 스레드에서 COM 을 한 번 초기화한다. 스레드가 끝날 때까지 해제하지 않는다.
        if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
            return;
        }
        // SAFETY: COM 초기화 뒤 프로세스 안 서버를 만든다.
        let automation: IUIAutomation = match unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
            Ok(a) => a,
            Err(_) => return,
        };
        while let Ok(request) = rx.recv() {
            match request {
                Request::In { hwnd, p, press, self_pid, reply, ticket } => {
                    let found = inside(&automation, hwnd, p, press.as_ref(), self_pid);
                    answer(ticket, &reply, found);
                }
                Request::Menus { hwnd, reply, ticket } => answer(ticket, &reply, count_menus(&automation, hwnd)),
                Request::Password { hwnd, self_pid, reply, ticket } => {
                    let found = scan(&automation, hwnd, self_pid, Want::Password).and_then(|s| password_answer(s.password, s.complete));
                    answer(ticket, &reply, found);
                }
                Request::Map { hwnd, self_pid, reply, ticket } => answer(ticket, &reply, read_map(&automation, hwnd, self_pid)),
                Request::ControlAt { x, y, self_pid, reply, ticket } => answer(ticket, &reply, read_control(&automation, x, y, self_pid)),
                Request::Focus { hwnd_pid, reply, ticket } => answer(ticket, &reply, read_field(&automation, hwnd_pid)),
            }
        }
    });
    spawned.ok().map(|_| tx)
}

/// 요청 하나를 보내고 `REPLY_TIMEOUT` 안에 답을 받는다. 앞의 요청이 아직 처리 중이면 보내지 않고 `Busy`.
fn ask<T>(make: impl FnOnce(Sender<Option<T>>, Ticket) -> Request) -> Read<T> {
    ask_within(REPLY_TIMEOUT, make)
}

fn ask_within<T>(limit: Duration, make: impl FnOnce(Sender<Option<T>>, Ticket) -> Request) -> Read<T> {
    let Some(ticket) = IN_FLIGHT.try_begin() else { return Read::Busy };
    ask_with(ticket, limit, &|| false, make)
}

/// 답을 기다리다 `cancel` 이 참이 되면 그만둔다(`Timeout`).
fn ask_with<T>(ticket: Ticket, limit: Duration, cancel: &dyn Fn() -> bool, make: impl FnOnce(Sender<Option<T>>, Ticket) -> Request) -> Read<T> {
    let (reply, answer) = channel();
    if !WORKER.send(make(reply, ticket)) {
        return Read::Nothing;
    }
    let until = Instant::now() + limit;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match answer.recv_timeout(left.min(STOP_POLL)) {
            Ok(Some(value)) => return Read::Got(value),
            Ok(None) => return Read::Nothing,
            Err(RecvTimeoutError::Timeout) if !left.is_zero() && !cancel() => {}
            Err(_) => return Read::Timeout,
        }
    }
}

fn read_control_at(p: Point, self_pid: u32) -> Read<Control> {
    ask(|reply, ticket| Request::ControlAt { x: p.x, y: p.y, self_pid, reply, ticket })
}

/// 화면 점의 컨트롤. 읽을 수 없으면(권한·앱 미지원·읽지 않는 종류·시간 초과) `None`.
pub fn control_at(p: Point, self_pid: u32) -> Option<Control> {
    match read_control_at(p, self_pid) {
        Read::Got(control) => Some(control),
        Read::Nothing | Read::Timeout | Read::Busy => None,
    }
}

/// 창 안의 누를 수 있는 컨트롤 사각형(P4-2). 이름·값은 읽지 않는다.
pub fn controls_in(hwnd: isize, self_pid: u32) -> Option<Vec<Rect>> {
    match ask_within(MAP_TIMEOUT, |reply, ticket| Request::Map { hwnd, self_pid, reply, ticket }) {
        Read::Got(rects) => Some(rects),
        Read::Nothing | Read::Timeout | Read::Busy => None,
    }
}

fn read_map(automation: &IUIAutomation, hwnd: isize, self_pid: u32) -> Option<Vec<Rect>> {
    Some(scan(automation, hwnd, self_pid, Want::Map)?.found.into_iter().map(|f| f.rect).collect())
}

/// 창 안의 요소 하나를 읽거나 실행한 결과.
pub enum Inside {
    Read(Control),
    Acted(Invoked),
}

/// 화면에 보이는 메뉴(UI Automation `Menu`)의 수 — 메뉴 막대는 `MenuBar` 라 세지 않는다.
fn count_menus(automation: &IUIAutomation, hwnd: isize) -> Option<usize> {
    // SAFETY: 유효한 COM 포인터의 읽기 전용 호출이다. 이름·값은 가져오지 않는다.
    unsafe {
        let root = automation.ElementFromHandle(HWND(hwnd as *mut std::ffi::c_void)).ok()?;
        let cache = automation.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_ControlTypePropertyId).ok()?;
        cache.AddProperty(UIA_IsOffscreenPropertyId).ok()?;
        let condition = automation.ControlViewCondition().ok()?;
        let all = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache).ok()?;
        let total = all.Length().ok().filter(|n| *n <= DEEP_SCAN)?;
        let menus = (0..total)
            .filter_map(|i| all.GetElement(i).ok())
            .filter(|e| e.CachedControlType().is_ok_and(|t| t.0 == MENU) && e.CachedIsOffscreen().is_ok_and(|o| !o.as_bool()))
            .count();
        Some(menus)
    }
}

/// 점을 덮는 컨트롤 가운데 가장 작은 것. `press` 가 있으면 패턴을 **한 번만** 부른다(실패해도 다른 방법으로 다시 누르지 않는다).
/// 다 훑지 못했으면 `None` — 더 안쪽의 컨트롤을 놓치고 그것을 감싼 것을 고를 수 있다.
fn inside(automation: &IUIAutomation, hwnd: isize, p: Point, press: Option<&Press>, self_pid: u32) -> Option<Inside> {
    let hit = scan(automation, hwnd, self_pid, Want::At { p, press: press.is_some() })
        .filter(|s| s.complete)?
        .found
        .into_iter()
        .min_by_key(|f| i64::from(f.rect.width) * i64::from(f.rect.height))?;
    if let Some(press) = press {
        // 기다리던 쪽이 이미 그만뒀으면 누르지 않는다.
        return press.claim().then(|| Inside::Acted(perform(&hit.element, hit.role.is_none())));
    }
    // 목록 항목(`role` 없음)은 누를 때만 들어온다.
    let role = hit.role?;
    // SAFETY: 유효한 요소의 읽기 전용 속성 조회. 값·텍스트는 읽지 않는다.
    let name = name_ok(&unsafe { hit.element.CurrentName() }.ok()?.to_string())?;
    let automation_id = unsafe { hit.element.CurrentAutomationId() }.map(|s| s.to_string()).unwrap_or_default();
    let id = format!("{}:{}:{},{},{},{}:{}", hit.pid, hit.control_type, hit.rect.x, hit.rect.y, hit.rect.width, hit.rect.height, automation_id);
    let center = Point { x: hit.rect.x + hit.rect.width / 2, y: hit.rect.y + hit.rect.height / 2 };
    // 켜고 끄는 단추는 스위치다 — 일반 단추로 읽으면 승인 카드가 생략된다(plan/46 K-26).
    // SAFETY: 유효한 요소의 패턴 조회. 부르지 않는다.
    let toggles = hit.control_type == BUTTON && unsafe { hit.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }.is_ok();
    let role = if toggles { Role::Switch } else { role };
    let state = state_of_element(&hit.element, role);
    Some(Inside::Read(Control { id, role, name, center, rect: hit.rect, state }))
}

/// 누르기 → 켜고 끄기 → 고르기 순으로 있는 패턴 하나만 부른다. 부른 뒤 실패하면 "갔는지 모름"이다.
/// 목록 항목(`item`)은 켜고 끄지 않는다 — 항목을 누른 것이지 그 안의 체크를 바꾼 것이 아니다.
fn perform(element: &IUIAutomationElement, item: bool) -> Invoked {
    // SAFETY: 유효한 요소의 패턴 조회와 호출이다.
    unsafe {
        let outcome = |r: windows::core::Result<()>| if r.is_ok() { Invoked::Done } else { Invoked::Unknown };
        if let Ok(p) = element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            return outcome(p.Invoke());
        }
        let toggle = element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok().filter(|_| !item);
        if let Some(p) = toggle {
            return outcome(p.Toggle());
        }
        if let Ok(p) = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
            return outcome(p.Select());
        }
        Invoked::Unsupported
    }
}

struct Found {
    element: IUIAutomationElement,
    rect: Rect,
    /// `None` 은 누를 때만 후보인 목록 항목([`presses_item`]).
    role: Option<Role>,
    pid: i32,
    control_type: i32,
}

/// 캐시에 프레임워크 이름이 있는 목록 항목을 [`presses_item`] 로 가른다.
fn item_presses(element: &IUIAutomationElement) -> bool {
    // SAFETY: 유효한 요소의 캐시 속성·패턴 조회. 부르지 않는다.
    unsafe {
        let Ok(framework) = element.CachedFrameworkId() else { return false };
        let framework = framework.to_string();
        let invoke = element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok();
        let selection = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok();
        presses_item(LIST_ITEM, &framework, invoke, selection)
    }
}

struct Scan {
    found: Vec<Found>,
    /// 비밀번호 칸이 하나라도 있었는가.
    password: bool,
    /// 요소 상한에 걸리지 않고 끝까지 훑었는가.
    complete: bool,
}

/// 무엇을 찾으려고 창을 훑는가.
#[derive(Clone, Copy)]
enum Want {
    /// 창 전체의 컨트롤(번호 표시) — 개수를 제한한다.
    Map,
    /// 비밀번호 칸이 있는지만.
    Password,
    /// 이 점을 덮는 컨트롤. `press` 면 누를 때만 후보인 목록 항목도 넣는다.
    At { p: Point, press: bool },
}

impl Want {
    fn scan_limit(self) -> i32 {
        match self {
            Want::Map => MAP_SCAN,
            Want::Password | Want::At { .. } => DEEP_SCAN,
        }
    }

    /// 이 사각형의 컨트롤을 담는가. 개수 상한은 번호 표시에만 있다 — 점을 찾을 때 뒤쪽 단추가 빠지면 감싼 컨트롤이 눌린다.
    fn takes(self, rect: Rect, taken: usize) -> bool {
        match self {
            Want::Map => taken < MAP_LIMIT,
            Want::Password => false,
            Want::At { p, .. } => p.x >= rect.x && p.y >= rect.y && p.x < rect.x + rect.width && p.y < rect.y + rect.height,
        }
    }
}

/// 비밀번호 칸이 있는가 — 끝까지 훑지 못했는데 없었으면 "모름"이다.
fn password_answer(seen: bool, complete: bool) -> Option<bool> {
    (seen || complete).then_some(seen)
}

fn scan(automation: &IUIAutomation, hwnd: isize, self_pid: u32, want: Want) -> Option<Scan> {
    let press = matches!(want, Want::At { press: true, .. });
    // SAFETY: 아래는 모두 유효한 COM 포인터의 읽기 전용 호출이다. 값·텍스트·이름은 가져오지 않는다.
    unsafe {
        let root = automation.ElementFromHandle(HWND(hwnd as *mut std::ffi::c_void)).ok()?;
        let cache = automation.CreateCacheRequest().ok()?;
        for property in [
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_ProcessIdPropertyId,
        ] {
            cache.AddProperty(property).ok()?;
        }
        if press {
            cache.AddProperty(UIA_FrameworkIdPropertyId).ok()?;
        }
        let condition = automation.ControlViewCondition().ok()?;
        let all = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache).ok()?;
        let mut found = Vec::new();
        let mut secret = false;
        let (total, limit) = (all.Length().ok()?, want.scan_limit());
        for i in 0..total.min(limit) {
            let Ok(element) = all.GetElement(i) else { continue };
            let (Ok(control_type), Ok(pid), Ok(enabled), Ok(password), Ok(offscreen), Ok(r)) = (
                element.CachedControlType(),
                element.CachedProcessId(),
                element.CachedIsEnabled(),
                element.CachedIsPassword(),
                element.CachedIsOffscreen(),
                element.CachedBoundingRectangle(),
            ) else {
                continue;
            };
            let info = Info {
                pid,
                self_pid,
                enabled: enabled.as_bool(),
                password: password.as_bool(),
                offscreen: offscreen.as_bool(),
                control_type: control_type.0,
                toggle_available: false,
            };
            secret |= password.as_bool() && !offscreen.as_bool();
            let (width, height) = (r.right - r.left, r.bottom - r.top);
            if width < 1 || height < 1 {
                continue;
            }
            let rect = Rect { x: r.left, y: r.top, width, height };
            if !want.takes(rect, found.len()) {
                continue;
            }
            if let Some(role) = accept(&info) {
                found.push(Found { element, rect, role: Some(role), pid, control_type: control_type.0 });
            } else if press && control_type.0 == LIST_ITEM && usable(&info) && item_presses(&element) {
                found.push(Found { element, rect, role: None, pid, control_type: control_type.0 });
            }
        }
        Some(Scan { found, password: secret, complete: total <= limit })
    }
}

/// 창 `hwnd` 안에서 점을 덮는 컨트롤(P4-8) — 가려져 있어도 읽는다.
pub fn control_in(hwnd: isize, p: Point, self_pid: u32) -> Option<Control> {
    match ask_within(MAP_TIMEOUT, |reply, ticket| Request::In { hwnd, p, press: None, self_pid, reply, ticket }) {
        Read::Got(Inside::Read(control)) => Some(control),
        _ => None,
    }
}

/// 그 컨트롤을 패턴으로 한 번 누른다. 제때 답이 없거나 중지했으면 아직 누르지 않은 요청을 거두고, 이미 누르기 시작했으면
/// 눌렸는지 모른다. 앞의 읽기가 늦어지고 있으면 끝나기를 잠시 기다린다.
pub fn invoke_in(hwnd: isize, p: Point, self_pid: u32, cancel: &dyn Fn() -> bool) -> Invoked {
    let until = Instant::now() + MAP_TIMEOUT;
    let ticket = loop {
        if let Some(ticket) = IN_FLIGHT.try_begin() {
            break ticket;
        }
        if cancel() || Instant::now() >= until {
            return Invoked::NotSent;
        }
        std::thread::sleep(STOP_POLL);
    };
    let press = Press::default();
    let sent = press.clone();
    match ask_with(ticket, MAP_TIMEOUT, cancel, |reply, ticket| Request::In { hwnd, p, press: Some(sent), self_pid, reply, ticket }) {
        Read::Got(Inside::Acted(outcome)) => outcome,
        Read::Got(Inside::Read(_)) | Read::Nothing => Invoked::Unsupported,
        Read::Timeout | Read::Busy if press.claim() => Invoked::NotSent,
        Read::Timeout | Read::Busy => Invoked::Unknown,
    }
}

/// 창 안에 보이는 메뉴 수. 읽지 못하면 `None`.
pub fn menus_in(hwnd: isize) -> Option<usize> {
    match ask_within(MAP_TIMEOUT, |reply, ticket| Request::Menus { hwnd, reply, ticket }) {
        Read::Got(count) => Some(count),
        _ => None,
    }
}

/// 창에 비밀번호 칸이 있는가. 읽지 못하면 `None`.
pub fn has_password(hwnd: isize, self_pid: u32) -> Option<bool> {
    match ask_within(MAP_TIMEOUT, |reply, ticket| Request::Password { hwnd, self_pid, reply, ticket }) {
        Read::Got(found) => Some(found),
        _ => None,
    }
}

/// 키보드 포커스 칸(이름·종류·내용은 읽지 않는다).
pub fn focused_field(window_pid: u32) -> Option<FieldRef> {
    match field_read(window_pid) {
        FieldRead::Field(field) => Some(field),
        FieldRead::Absent | FieldRead::Unavailable => None,
    }
}

/// 포커스 칸 — 제때 못 읽은 것(`Unavailable`)은 "칸이 없다"가 아니다.
pub fn field_read(window_pid: u32) -> FieldRead {
    match ask(|reply, ticket| Request::Focus { hwnd_pid: window_pid, reply, ticket }) {
        Read::Got(field) => FieldRead::Field(field),
        Read::Nothing => FieldRead::Absent,
        Read::Timeout | Read::Busy => FieldRead::Unavailable,
    }
}

/// 컨트롤 상태 확인의 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum StateRead {
    /// 같은 컨트롤이고 지금 상태(모르면 `None`).
    Now(Option<bool>),
    /// 그 자리에 같은 컨트롤이 없다 — 사라졌거나 다른 것으로 바뀌었다.
    Gone,
    /// 제때 읽지 못했다 — 사라진 것이 아니라 모르는 것이다.
    Unavailable,
}

/// 읽은 결과를 기록한 컨트롤 id 와 맞춘다.
pub fn classify_state(read: Read<Control>, bound_id: &str) -> StateRead {
    match read {
        Read::Got(now) if now.id == bound_id => StateRead::Now(now.state),
        Read::Got(_) | Read::Nothing => StateRead::Gone,
        Read::Timeout | Read::Busy => StateRead::Unavailable,
    }
}

/// 같은 컨트롤의 지금 상태.
pub fn state_of(control: &Control, self_pid: u32) -> StateRead {
    classify_state(read_control_at(control.center, self_pid), &control.id)
}

// ─────────────────────────── 읽기 ───────────────────────────

fn read_control(automation: &IUIAutomation, x: i32, y: i32, self_pid: u32) -> Option<Control> {
    let hit = element_at(automation, x, y, self_pid)?;
    // 경계 사각형 중심에서 다시 맞혀 **같은 요소**가 나와야 한다(다른 컨트롤에 가려진 경우를 거른다).
    let rect = bounds(&hit.element)?;
    let center = Point { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
    let again = element_at(automation, center.x, center.y, self_pid)?;
    // SAFETY: 두 요소는 방금 얻은 유효한 COM 포인터다.
    if !unsafe { automation.CompareElements(&hit.element, &again.element) }.ok()?.as_bool() {
        return None;
    }
    // SAFETY(이하 `Current*`): 유효한 요소의 읽기 전용 속성 조회다. 값·텍스트 패턴은 부르지 않는다.
    let name = name_ok(&unsafe { hit.element.CurrentName() }.ok()?.to_string())?;
    let automation_id = unsafe { hit.element.CurrentAutomationId() }.map(|s| s.to_string()).unwrap_or_default();
    let id = format!("{}:{}:{},{},{},{}:{}", hit.pid, hit.control_type, rect.x, rect.y, rect.width, rect.height, automation_id);
    let state = state_of_element(&hit.element, hit.role);
    Some(Control { id, role: hit.role, name, center, rect, state })
}

struct Hit {
    element: IUIAutomationElement,
    role: Role,
    pid: i32,
    control_type: i32,
}

fn element_at(automation: &IUIAutomation, x: i32, y: i32, self_pid: u32) -> Option<Hit> {
    // SAFETY: 값 인자뿐인 UIA 조회다.
    let mut element = unsafe { automation.ElementFromPoint(POINT { x, y }) }.ok()?;
    // SAFETY: 위와 같다. 트리 걷기는 이 스레드의 `IUIAutomation` 으로만 한다.
    let walker = unsafe { automation.ControlViewWalker() }.ok()?;
    for _ in 0..=MAX_CLIMB {
        let control_type = unsafe { element.CurrentControlType() }.ok()?.0;
        if control_type == TEXT || control_type == IMAGE {
            element = unsafe { walker.GetParentElement(&element) }.ok()?;
            continue;
        }
        let info = Info {
            pid: unsafe { element.CurrentProcessId() }.ok()?,
            self_pid,
            enabled: unsafe { element.CurrentIsEnabled() }.ok()?.as_bool(),
            password: unsafe { element.CurrentIsPassword() }.ok()?.as_bool(),
            offscreen: unsafe { element.CurrentIsOffscreen() }.ok()?.as_bool(),
            control_type,
            toggle_available: unsafe { element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }.is_ok(),
        };
        let role = accept(&info)?;
        return Some(Hit { element, role, pid: info.pid, control_type });
    }
    None
}

fn bounds(element: &IUIAutomationElement) -> Option<Rect> {
    // SAFETY: 읽기 전용 속성 조회.
    let r = unsafe { element.CurrentBoundingRectangle() }.ok()?;
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    (width >= 1 && height >= 1).then_some(Rect { x: r.left, y: r.top, width, height })
}

fn state_of_element(element: &IUIAutomationElement, role: Role) -> Option<bool> {
    // SAFETY: 읽기 전용 패턴 조회. 패턴이 없거나 실패하면 `None` — 절대 `false` 로 추정하지 않는다.
    unsafe {
        match role {
            Role::Switch | Role::Checkbox => {
                let p = element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok()?;
                state_from_toggle(p.CurrentToggleState().ok()?.0)
            }
            Role::Radio | Role::Tab => {
                let p = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).ok()?;
                Some(p.CurrentIsSelected().ok()?.as_bool())
            }
            Role::MenuItem => {
                let p = element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).ok()?;
                state_from_expand(p.CurrentExpandCollapseState().ok()?.0)
            }
            Role::Button | Role::Link => None,
        }
    }
}

fn read_field(automation: &IUIAutomation, window_pid: u32) -> Option<FieldRef> {
    // SAFETY: 읽기 전용 조회. 이름·종류·값은 읽지 않는다.
    let element = unsafe { automation.GetFocusedElement() }.ok()?;
    let pid = unsafe { element.CurrentProcessId() }.ok()?;
    if pid <= 0 || pid as u32 != window_pid || !unsafe { element.CurrentHasKeyboardFocus() }.ok()?.as_bool() {
        return None;
    }
    let rect = bounds(&element)?;
    let control_type = unsafe { element.CurrentControlType() }.ok()?.0;
    let automation_id = unsafe { element.CurrentAutomationId() }.map(|s| s.to_string()).unwrap_or_default();
    Some(FieldRef { id: format!("{pid}:{control_type}:{automation_id}"), rect })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(id: &str, state: Option<bool>) -> Control {
        Control {
            id: id.into(),
            role: Role::Checkbox,
            name: "Dark".into(),
            center: Point { x: 10, y: 10 },
            rect: Rect { x: 0, y: 0, width: 20, height: 20 },
            state,
        }
    }

    /// 보이지 않는 글자를 끼운 이름은 읽지 않은 것으로 친다 — 위험 단어 판정을 빗겨 간다.
    #[test]
    fn names_with_hidden_characters_are_not_trusted() {
        for hidden in ['\u{200B}', '\u{00AD}', '\u{034F}', '\u{115F}', '\u{1160}', '\u{3164}', '\u{FFA0}', '\u{FE0F}', '\u{180E}', '\u{206A}', '\u{E0061}'] {
            assert_eq!(name_ok(&format!("삭{hidden}제")), None, "U+{:04X}", hidden as u32);
        }
        assert_eq!(name_ok("삭제").as_deref(), Some("삭제"));
    }

    #[test]
    fn a_timeout_is_not_reported_as_a_gone_control() {
        assert_eq!(classify_state(Read::Timeout, "a"), StateRead::Unavailable, "시간 초과는 사라짐이 아니다");
        assert_eq!(classify_state(Read::Nothing, "a"), StateRead::Gone);
        assert_eq!(classify_state(Read::Got(control("b", Some(true))), "a"), StateRead::Gone, "다른 컨트롤이 되었다");
        assert_eq!(classify_state(Read::Got(control("a", Some(true))), "a"), StateRead::Now(Some(true)));
        assert_eq!(classify_state(Read::Got(control("a", None)), "a"), StateRead::Now(None));
    }

    #[test]
    fn only_one_request_is_in_flight_until_the_worker_finishes_it() {
        static GATE: InFlight = InFlight::new();
        let first = GATE.try_begin().expect("처음엔 표를 준다");
        assert!(GATE.busy());
        assert!(GATE.try_begin().is_none(), "처리 중이면 줄을 세우지 않는다");
        drop(first);
        assert!(!GATE.busy());
        assert!(GATE.try_begin().is_some(), "끝나면 다시 받는다");
    }

    /// 제한 시간이 지났거나 중지해 거둔 요청은 작업 스레드가 뒤늦게 누르지 않는다. 먼저 누르기 시작했으면 거둘 수 없다.
    #[test]
    fn a_press_is_either_made_or_withdrawn_never_both() {
        let late = Press::default();
        assert!(late.claim(), "기다리던 쪽이 거둔다");
        assert!(!late.clone().claim(), "작업 스레드는 누르지 않는다");
        let made = Press::default();
        assert!(made.clone().claim(), "작업 스레드가 먼저 누른다");
        assert!(!made.claim(), "거두지 못했으니 결과를 모르는 것이다");
    }

    #[test]
    fn a_window_that_was_not_read_to_the_end_is_not_called_free_of_password_fields() {
        assert_eq!(password_answer(false, true), Some(false));
        assert_eq!(password_answer(true, false), Some(true));
        assert_eq!(password_answer(false, false), None, "뒤쪽에 있을 수 있다");
    }

    /// 번호 표시의 200개 상한이 누를 대상을 고르는 데 걸리면 201번째 단추 대신 그것을 감싼 컨트롤이 눌린다.
    #[test]
    fn the_control_under_the_point_is_found_however_many_come_before_it() {
        let button = Rect { x: 10, y: 10, width: 20, height: 20 };
        let at = |x, y| Want::At { p: Point { x, y }, press: true };
        assert!(at(10, 29).takes(button, MAP_LIMIT + 5));
        assert!(!at(30, 10).takes(button, 0) && !at(9, 10).takes(button, 0));
        assert!(Want::Map.takes(button, MAP_LIMIT - 1) && !Want::Map.takes(button, MAP_LIMIT));
    }

    #[test]
    fn the_next_request_is_free_as_soon_as_the_answer_arrives() {
        static GATE: InFlight = InFlight::new();
        for _ in 0..200 {
            let ticket = GATE.try_begin().expect("답을 받았으면 다시 보낼 수 있다");
            let (reply, got) = channel();
            std::thread::spawn(move || answer(ticket, &reply, 1));
            assert_eq!(got.recv(), Ok(1));
        }
    }

    #[test]
    fn a_dead_worker_is_started_again() {
        use std::sync::atomic::AtomicUsize;
        static STARTS: AtomicUsize = AtomicUsize::new(0);
        /// 요청 하나를 받으면 죽는 스레드.
        fn dies_after_one() -> Option<Sender<Sender<u8>>> {
            STARTS.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = channel::<Sender<u8>>();
            std::thread::spawn(move || {
                let request = rx.recv();
                drop(rx);
                let _ = request.map(|reply| reply.send(7));
            });
            Some(tx)
        }
        static LINE: Worker<Sender<u8>> = Worker::new(dies_after_one);
        for _ in 0..3 {
            let (reply, got) = channel();
            assert!(LINE.send(reply));
            assert_eq!(got.recv(), Ok(7));
        }
        assert_eq!(STARTS.load(Ordering::SeqCst), 3);
        static NEVER: Worker<u8> = Worker::new(|| None);
        assert!(!NEVER.send(1), "만들 수 없으면 보내지 못했다고 답한다");
    }

    fn info(control_type: i32) -> Info {
        Info { pid: 200, self_pid: 100, enabled: true, password: false, offscreen: false, control_type, toggle_available: false }
    }

    #[test]
    fn only_the_seven_clickable_kinds_are_readable() {
        assert_eq!(accept(&info(BUTTON)), Some(Role::Button));
        assert_eq!(accept(&info(HYPERLINK)), Some(Role::Link));
        assert_eq!(accept(&info(CHECK_BOX)), Some(Role::Checkbox));
        assert_eq!(accept(&info(TAB_ITEM)), Some(Role::Tab));
        assert_eq!(accept(&info(RADIO_BUTTON)), Some(Role::Radio));
        assert_eq!(accept(&info(MENU_ITEM)), Some(Role::MenuItem));
        // 목록 항목은 읽지 않는다 — XAML 항목만 누를 때 후보가 된다.
        assert_eq!(accept(&info(LIST_ITEM)), None);
        assert!(presses_item(LIST_ITEM, "XAML", false, true) && presses_item(LIST_ITEM, "WinUI", true, false));
        assert!(!presses_item(LIST_ITEM, "Win32", true, true), "네이티브 목록은 창 메시지를 쓴다");
        assert!(!presses_item(LIST_ITEM, "Chrome", true, true));
        assert!(!presses_item(LIST_ITEM, "XAML", false, false) && !presses_item(BUTTON, "XAML", true, true));
        // Edit 50004 · ComboBox 50003 · Spinner 50016 · Window 50032 · Document 50030 · List 50008
        for kind in [50004, 50003, 50016, 50032, 50030, 50008, TEXT, IMAGE] {
            assert_eq!(accept(&info(kind)), None, "{kind}");
        }
    }

    #[test]
    fn a_toggleable_button_is_a_switch() {
        assert_eq!(role_of(BUTTON, true), Some(Role::Switch));
        assert_eq!(role_of(CHECK_BOX, true), Some(Role::Checkbox));
    }

    #[test]
    fn password_disabled_offscreen_and_own_process_are_never_read() {
        let base = info(BUTTON);
        assert_eq!(accept(&Info { password: true, ..base }), None);
        assert_eq!(accept(&Info { enabled: false, ..base }), None);
        assert_eq!(accept(&Info { offscreen: true, ..base }), None);
        assert_eq!(accept(&Info { pid: 100, ..base }), None, "Connect Code 자신");
        assert_eq!(accept(&Info { pid: 0, ..base }), None);
    }

    #[test]
    fn names_must_be_short_and_not_blank() {
        assert_eq!(name_ok("  Save  ").as_deref(), Some("Save"));
        assert_eq!(name_ok("   "), None);
        assert_eq!(name_ok(""), None);
        assert!(name_ok(&"가".repeat(96)).is_some());
        assert_eq!(name_ok(&"가".repeat(97)), None, "긴 글은 이름이 아니라 내용일 수 있다");
    }

    #[test]
    fn disguised_names_are_treated_as_unread() {
        assert_eq!(name_ok("De\u{200B}lete"), None, "폭 없는 문자");
        assert_eq!(name_ok("Save\u{202E}txt"), None, "양방향 제어");
        assert_eq!(name_ok("OK\nDelete everything"), None, "줄바꿈");
        assert_eq!(name_ok("Pay\u{0007}"), None, "제어문자");
        assert_eq!(name_ok("\u{FEFF}OK"), None, "BOM");
        // 보통 이름과 줄바꿈 없는 공백은 그대로 읽힌다.
        assert_eq!(name_ok("Enregistrer sous\u{00A0}:").as_deref(), Some("Enregistrer sous\u{00A0}:"));
        assert_eq!(name_ok("저장").as_deref(), Some("저장"));
    }

    #[test]
    fn states_are_never_guessed() {
        assert_eq!(state_from_toggle(0), Some(false));
        assert_eq!(state_from_toggle(1), Some(true));
        assert_eq!(state_from_toggle(2), None);
        assert_eq!(state_from_expand(0), Some(false));
        assert_eq!(state_from_expand(1), Some(true));
        assert_eq!(state_from_expand(2), None);
        assert_eq!(state_from_expand(3), None);
    }
}
