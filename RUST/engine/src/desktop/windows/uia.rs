//! UI Automation — 화면 점의 컨트롤 **이름·종류·상태**만 읽는다(P3). 값·입력한 글은 읽지 않는다.
//!
//! COM 호출은 전용 스레드 하나에서만 한다. 요청은 채널로 보내고 답은 `REPLY_TIMEOUT` 안에 받는다 — 느린 앱이
//! 엔진을 붙잡지 못하게 하는 장치다. 시간이 넘으면 `None` 이며, 호출하는 쪽은 그것을 "읽을 수 없음 → 묻는다"로 다룬다.
//!
//! 읽지 않는 것: `ValuePattern`·`TextPattern`(입력 칸의 내용), 비밀번호 칸·입력 칸·콤보·스피너·창 컨트롤 자체.
use crate::desktop::driver::{Control, FieldRef, Point, Rect, Role};
use std::sync::mpsc::{channel, Sender};
use std::sync::OnceLock;
use std::time::Duration;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, UIA_ExpandCollapsePatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
};

/// 한 번의 읽기에 기다리는 상한.
const REPLY_TIMEOUT: Duration = Duration::from_millis(800);
/// 맨 안쪽 요소가 글자·그림이면 위로 올라가는 최대 단계 (버튼 글자·아이콘이 가장 안쪽일 수 있다).
const MAX_CLIMB: usize = 4;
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
    if info.pid <= 0 || info.pid as u32 == info.self_pid || !info.enabled || info.password || info.offscreen {
        return None;
    }
    role_of(info.control_type, info.toggle_available)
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

/// 이름이 쓸 만한가 — 공백뿐이거나 96자를 넘으면 읽지 않은 것으로 친다(긴 글은 이름이 아니라 내용일 수 있다).
/// 제어문자·폭 없는 문자·양방향 제어문자가 섞인 이름도 읽지 않은 것으로 친다 — 위험 단어 판정을 빗겨 가거나
/// 카드 문구를 속이는 데 쓰일 수 있다. 읽지 않은 컨트롤은 카드로 묻는 쪽이라 안전한 방향이다.
pub fn name_ok(raw: &str) -> Option<String> {
    let name = raw.trim();
    let clean = !name.chars().any(|c| c.is_control() || crate::desktop::review::is_hidden_format(c));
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
    ControlAt { x: i32, y: i32, self_pid: u32, reply: Sender<Option<Control>> },
    Focus { hwnd_pid: u32, reply: Sender<Option<FieldRef>> },
}

fn worker() -> Option<&'static Sender<Request>> {
    static WORKER: OnceLock<Option<Sender<Request>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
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
                        Request::ControlAt { x, y, self_pid, reply } => {
                            let _ = reply.send(read_control(&automation, x, y, self_pid));
                        }
                        Request::Focus { hwnd_pid, reply } => {
                            let _ = reply.send(read_field(&automation, hwnd_pid));
                        }
                    }
                }
            });
            spawned.ok().map(|_| tx)
        })
        .as_ref()
}

/// 화면 점의 컨트롤. 읽을 수 없으면(권한·앱 미지원·읽지 않는 종류·시간 초과) `None`.
pub fn control_at(p: Point, self_pid: u32) -> Option<Control> {
    let (reply, answer) = channel();
    worker()?.send(Request::ControlAt { x: p.x, y: p.y, self_pid, reply }).ok()?;
    answer.recv_timeout(REPLY_TIMEOUT).ok().flatten()
}

/// 키보드 포커스 칸(이름·종류·내용은 읽지 않는다).
pub fn focused_field(window_pid: u32) -> Option<FieldRef> {
    let (reply, answer) = channel();
    worker()?.send(Request::Focus { hwnd_pid: window_pid, reply }).ok()?;
    answer.recv_timeout(REPLY_TIMEOUT).ok().flatten()
}

/// 같은 컨트롤의 지금 상태. 다시 찾을 수 없거나 다른 컨트롤이 되었으면 `None`(= 사라짐).
pub fn state_of(control: &Control, self_pid: u32) -> Option<Option<bool>> {
    let now = control_at(control.center, self_pid)?;
    (now.id == control.id).then_some(now.state)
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
