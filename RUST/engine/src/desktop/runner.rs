//! 단계 실행기 — 검증된 묶음을 한 단계씩 입력으로 바꾼다. 플랫폼과 무관하다(`DesktopDriver` 트레이트만 안다).
//!
//! 규칙: **모든 입력 직전** 중지·개입·디스플레이를 확인한다. 자동 재시도는 없다(ACT-1) — 입력 호출이 실패하면
//! 그 자리에서 멈추고 같은 입력을 다시 보내지 않는다. 커서 이동을 한 번 더 하는 것만 허용한다(클릭이 아니다).
use super::contract::{chord_keys, normalize_app, type_units, Action, Batch, Step};
use super::effect::Kind;
use super::review::{self, AskBefore};
use serde_json::{json, Value};
use super::driver::{Button, Control, DesktopDriver, DesktopError, FieldRead, FieldRef, FocusRef, Frame, Integrity, Key, Point, Rect, Role, WindowRef};
use super::geometry;
use super::guard::{check_window, Binding, Watch, KEYBOARD_DRIFT_PX};
use super::interrupt::InterruptBus;
use super::Stop;
use std::sync::Arc;

/// 글자 사이 간격 — opensky `typeWindowsText`.
const TYPE_GAP_MS: u64 = 15;
/// 키를 보낼 창이 잠시 앞에서 사라지는 것을 봐주는 시간 (창 전환 중·작업 표시줄) — opensky `foreground`.
const FOREGROUND_GRACE_MS: u64 = 400;
const FOREGROUND_POLL_MS: u64 = 5;
/// 클릭·실행 뒤 앞 창이 자리 잡길 기다리는 시간 (키 대상을 정하기 직전).
const SETTLE_MS: u64 = 120;
/// `open` 뒤 기대한 앞 창을 기다리는 상한과 간격 (ACT-12).
const OPEN_WAIT_MS: u64 = 5_000;
const OPEN_POLL_MS: u64 = 50;
/// 확인하지 못한 앱이 앞에 오길 다음 키 입력 직전에 더 기다리는 시간.
const OPEN_SEEN_MS: u64 = 2_000;
/// 기대하지 않은 프로그램이 이만큼 앞에 머물면 멈춘다.
const OPEN_OTHER_MS: u64 = 400;
/// 클릭 직전 패치 비교를 다시 시도하는 상한과 간격 — 캐럿 깜박임 한 주기보다 길게.
const PATCH_RETRY_MS: u64 = 1_200;
const PATCH_RETRY_STEP_MS: u64 = 60;
/// 휠 뒤 칸이 다 밀리길 기다리는 상한과 간격 — 부드러운 스크롤은 곧바로 끝나지 않는다.
const SCROLL_WAIT_MS: u64 = 1_000;
const SCROLL_POLL_MS: u64 = 100;
/// 토글 컨트롤 클릭 뒤 상태가 바뀌길 기다리는 상한과 간격 (ACT-11).
const STATE_WAIT_MS: u64 = 1_000;
const STATE_POLL_MS: u64 = 100;
/// 글자를 치는 동안 UI Automation 칸 확인(프로세스 간 호출이라 느릴 수 있다)의 최소 간격.
/// 창·포커스 HWND 확인은 글자마다 한다 — 칸 읽기만 솎는다. 읽기가 느리면 간격을 그 시간의 `FIELD_CHECK_SLOWDOWN` 배로 늘려
/// 입력 시간의 대부분이 칸 읽기가 되지 않게 한다.
const FIELD_CHECK_MS: u64 = 150;
/// 칸을 읽을 수 없는 앱(UWP·Chromium·Electron 등)에 글자를 칠 때 결과에 남기는 안내 — 칸이 바뀌어도 막지 못한다.
pub const FIELD_UNVERIFIED_NOTE: &str =
    "The input field could not be read, so a focus change inside the app would not have been detected. Check the new image.";
/// 실행했는지 확인할 기준 프로그램이 없는 `open` 의 안내.
/// 창의 권한 수준을 알 수 없을 때(프로세스를 열 수 없는 보호 프로세스 등)의 안내. 권한이 높다고 확인된 창은 이미 거부된다.
pub const INTEGRITY_UNKNOWN_NOTE: &str =
    "Could not tell whether that window runs as administrator. If the screen did not change, it may be blocking input.";
pub const OPEN_UNVERIFIED_NOTE: &str = "Could not verify that the app opened. Check the new image.";
/// 토글을 눌렀지만 앱이 제때 상태를 알려 주지 않아 바뀌었는지 확인하지 못했다.
pub const STATE_UNVERIFIED_NOTE: &str =
    "The control state could not be read in time, so the toggle was not verified. Check the new image before repeating the click.";
const FIELD_CHECK_SLOWDOWN: u64 = 4;
/// 칸 읽기가 제때 오지 않았을 때 다시 읽는 횟수와 간격.
const FIELD_RETRIES: u32 = 3;
const FIELD_RETRY_MS: u64 = 150;

fn read_field_settled(driver: &dyn DesktopDriver, window: &WindowRef) -> FieldRead {
    let mut read = driver.field_read(window);
    for _ in 0..FIELD_RETRIES {
        if read != FieldRead::Unavailable {
            break;
        }
        driver.pause(FIELD_RETRY_MS);
        read = driver.field_read(window);
    }
    read
}

/// 키를 보낼 칸을 정할 때의 읽기 — 끝내 못 읽으면 `None`(읽을 수 없는 칸).
pub(super) fn settled_field(driver: &dyn DesktopDriver, window: &WindowRef) -> Option<FieldRef> {
    match read_field_settled(driver, window) {
        FieldRead::Field(field) => Some(field),
        FieldRead::Absent | FieldRead::Unavailable => None,
    }
}

/// 같은 칸인가 — 입력할수록 커지거나 밀리는 칸(채팅 입력칸 등)은 식별자가 같고 자리가 겹치면 같은 칸이다.
/// 앱이 식별자(automation id)를 주지 않으면 크기·자리까지 같아야 한다.
fn same_field(seen: &FieldRef, now: &FieldRef) -> bool {
    let (a, b) = (seen.rect, now.rect);
    seen == now
        || (seen.id == now.id
            && !seen.id.ends_with(':')
            && a.x < b.x + b.width
            && b.x < a.x + a.width
            && a.y < b.y + b.height
            && b.y < a.y + a.height)
}

/// 휠에 밀린 같은 칸인가 — 자리는 보지 않는다. 앱이 식별자를 주지 않으면 크기는 같아야 한다.
fn same_field_moved(seen: &FieldRef, now: &FieldRef) -> bool {
    let size = |f: &FieldRef| (f.rect.width, f.rect.height);
    seen.id == now.id && (!seen.id.ends_with(':') || size(seen) == size(now))
}

/// 클릭하면 이 상태가 되어야 한다 — 상태를 모르면 `None`(확인하지 않는다).
/// opensky `guard.js expectedState`: 라디오·탭은 선택됨, 체크박스·스위치·메뉴는 지금의 반대.
pub fn expected_state(control: &Control) -> Option<bool> {
    let now = control.state?;
    match control.role {
        Role::Radio | Role::Tab => Some(true),
        Role::Checkbox | Role::Switch | Role::MenuItem => Some(!now),
        Role::Button | Role::Link => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    /// 끝낸 단계의 끝 위치(0부터 센 다음 단계 번호). `NeedsApproval { from }` 이면 `from` 과 같다.
    pub ran: usize,
    pub of: usize,
    pub stopped: Option<Stop>,
    /// 멈추지 않는 사실 ("앱이 앞으로 오지 않았다" 등).
    pub notes: Vec<String>,
    /// 글자를 치던 중에 멈췄으면 그 단계에서 이미 보낸 양.
    pub partial: Option<Partial>,
}

impl RunReport {
    /// 이 실행(`from` 단계부터)이 화면을 바꿨는가 — 글자·키를 보냈으면 글자 하나의 변화도 본다.
    /// `own`(프레임 좌표의 Connect Code 창)은 스스로 바뀌므로 작은 변화를 셀 때 뺀다.
    pub fn changed_screen(&self, batch: &Batch, from: usize, before: &Frame, after: &Frame, own: &[Rect]) -> bool {
        let sent = (self.ran + usize::from(self.partial.is_some())).min(batch.steps.len());
        let typed = batch.steps.get(from..sent).unwrap_or_default().iter().any(|s| matches!(s.action, Action::Type | Action::Press));
        screen_changed(before, after) || (typed && small_change(before, after, own))
    }
}

/// 글자를 치던 중 멈춘 단계 — 단계 번호(1부터)·보낸 글자 수·전체 글자 수.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Partial {
    pub step: usize,
    pub sent: usize,
    pub of: usize,
}

#[derive(Clone)]
struct KeyTarget {
    window: WindowRef,
    focus: Option<FocusRef>,
    /// UIA 로 본 칸(P3) — 읽을 수 없으면 `None`.
    field: Option<FieldRef>,
}

/// 앞에 온 것을 아직 보지 못한 `open` — 키를 보내기 전에 앞 창을 확인한다.
struct OpenCheck {
    /// 열기 직전의 앞 창.
    before: Option<WindowRef>,
    /// 앞으로 와야 할 프로그램(소문자). 모르면 비어 있다.
    expected: Vec<String>,
    until: u64,
}

impl OpenCheck {
    /// `front` 가 새로 열린 앱인가. 제목은 같은 프로그램일 때만 본다(새 탭) — 터미널은 제목이 저절로 바뀐다.
    fn is_opened(&self, front: &WindowRef) -> bool {
        let same = self.before.as_ref().filter(|w| w.hwnd == front.hwnd);
        if self.expected.is_empty() {
            return same.is_none();
        }
        self.expected.contains(&front.exe.to_lowercase()) && same.is_none_or(|w| w.title != front.title)
    }
}

struct Runtime<'a> {
    batch: &'a Batch,
    binding: &'a Binding,
    driver: &'a dyn DesktopDriver,
    cancel: &'a dyn Fn() -> bool,
    watch: Watch,
    key_target: Option<KeyTarget>,
    /// 엔진이 마지막으로 포인터를 둔 곳 — 위치 없는 scroll 이 쓴다.
    pointer: Point,
    /// 방금 화면을 바꿀 수 있는 단계(클릭·실행)를 했다 — 키 대상을 정하기 전에 잠시 기다린다.
    settle: bool,
    open_check: Option<OpenCheck>,
    notes: Vec<String>,
    partial: Option<Partial>,
    /// 칸을 읽을 수 없다는 안내를 이미 남겼는가(묶음당 한 번).
    field_note_added: bool,
    /// 권한 수준을 알 수 없다는 안내를 이미 남겼는가.
    integrity_note_added: bool,
}

/// 눌러 둔 키 — 정상 종료·오류·패닉 어느 쪽으로 나가도 역순으로 뗀다. 마우스 누름·뗌은 한 번의 호출이라 따로 추적하지 않는다.
struct HeldKeys<'a> {
    driver: &'a dyn DesktopDriver,
    keys: Vec<Key>,
}

impl HeldKeys<'_> {
    /// 모두 떼고 끝내 떼지 못한 것의 안내를 돌려준다. 하나가 실패해도 나머지를 계속 뗀다. 떼기는 한 번 더 해도 해롭지 않다.
    fn release(&mut self) -> Vec<String> {
        let mut failures = Vec::new();
        while let Some(key) = self.keys.pop() {
            if let Err(error) = self.driver.key_up(key).or_else(|_| self.driver.key_up(key)) {
                failures.push(format!("key release failed: {error}"));
            }
        }
        failures
    }
}

impl Drop for HeldKeys<'_> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Dry-run(P4-9) — 실제 실행과 같은 좌표 변환·창 검사·위험 판정을 거쳐 "무엇을 보낼지"만 만든다. 입력 호출은 없다.
/// 입력할 글의 원문은 싣지 않고 길이만 남긴다.
pub fn simulate(
    batch: &Batch,
    binding: &Binding,
    kinds: &[Option<Kind>],
    ask: AskBefore,
    driver: &dyn DesktopDriver,
) -> Vec<Value> {
    batch
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let at = step.at.map(|(x, y)| geometry::to_screen(&binding.display.grid, x, y));
            let window = match at {
                Some(p) => driver.window_at(p),
                None => binding.foreground.clone(),
            };
            // 표시는 입력이 아니다 — Connect Code 나 관리자 창 위에도 그린다.
            let blocked = window.as_ref().filter(|_| !super::marks::is_mark(step.action)).and_then(|w| check_window(driver, w).err());
            let kind = kinds.get(index).copied().flatten();
            let click_safe = review::click_is_safe(step, binding, index);
            let needs_approval = review::batch_needs_review(&[(step.clone(), kind, click_safe)], ask);
            let text = step.text.as_deref().unwrap_or("");
            let mut events = Vec::new();
            if let Some(p) = at {
                events.push(json!({ "op": "mouse_move", "x": p.x, "y": p.y }));
            }
            let click = |button: &str, count: u8| json!({ "op": "mouse_click", "button": button, "count": count });
            match step.action {
                Action::Move => {}
                Action::Label | Action::Box | Action::Line => {
                    events = vec![json!({ "op": "show_mark", "kind": step.action.name() })];
                }
                Action::Click => events.push(click("left", 1)),
                Action::DoubleClick => events.push(click("left", 2)),
                Action::RightClick => events.push(click("right", 1)),
                Action::Scroll => events.push(json!({ "op": "mouse_wheel", "delta": wheel_delta(step.dy.unwrap_or(0)) })),
                Action::Press => events.push(json!({ "op": "key_chord", "keys": text })),
                Action::Type => events.push(json!({
                    "op": "type",
                    "chars": text.chars().count(),
                    "utf16Units": text.encode_utf16().count(),
                    "hasNewline": text.contains('\n'),
                })),
                Action::Open => events.push(json!({ "op": "open_app", "app": text })),
                Action::Wait => events.push(json!({ "op": "wait", "seconds": step.seconds })),
            }
            // 앞 단계가 화면을 바꾸면 실제 실행은 여기서 다시 승인을 받는다.
            let reapproval = binding.first_change.is_some_and(|first| index > first) && at.is_some();
            json!({
                "index": index + 1,
                "action": step.action.name(),
                "at": at.map(|p| [p.x, p.y]),
                "window": window.map(|w| w.exe),
                "effect": kind.map(Kind::name),
                "needsApproval": needs_approval,
                "reapproval": reapproval,
                "blockedBy": blocked.map(|stop| stop.code()),
                "events": events,
            })
        })
        .collect()
}

/// `from` 단계부터 끝까지 실행한다. 멈추면 그 이유와 끝낸 단계 수를 돌려준다.
pub fn run(batch: &Batch, binding: &Binding, from: usize, driver: &dyn DesktopDriver, cancel: &dyn Fn() -> bool) -> RunReport {
    run_with(batch, binding, from, driver, cancel, None)
}

/// 입력을 보내는 동안임을 훅에 알린다 — 드롭(패닉 포함)하면 내린다.
struct Busy<'a>(&'a InterruptBus);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.set_busy(false);
    }
}

/// `run` 과 같되 저수준 훅의 중단 판정(P4-4)도 본다.
pub fn run_with(
    batch: &Batch,
    binding: &Binding,
    from: usize,
    driver: &dyn DesktopDriver,
    cancel: &dyn Fn() -> bool,
    interrupts: Option<&Arc<InterruptBus>>,
) -> RunReport {
    let of = batch.steps.len();
    let mut watch = Watch::begin(driver);
    let _busy = interrupts.map(|bus| {
        watch.attach(bus.clone());
        bus.set_busy(true);
        Busy(bus)
    });
    let mut rt = Runtime {
        batch,
        binding,
        driver,
        cancel,
        watch,
        key_target: binding.foreground.clone().map(|window| KeyTarget { window, focus: binding.focus, field: binding.field.clone() }),
        pointer: binding.cursor,
        settle: false,
        open_check: None,
        notes: Vec::new(),
        partial: None,
        field_note_added: false,
        integrity_note_added: false,
    };
    // 묶음 시작 때 고정된 키 대상 창도 권한 수준을 못 읽었다면 알린다(plan/41 Q-37).
    if let Some(target) = rt.key_target.clone() {
        rt.note_unknown_integrity(&target.window);
    }
    let mut index = from;
    while index < of {
        if let Err(stop) = rt.step(index) {
            return RunReport { ran: index, of, stopped: Some(stop), notes: rt.notes, partial: rt.partial };
        }
        index += 1;
    }
    RunReport { ran: of, of, stopped: None, notes: rt.notes, partial: None }
}

impl Runtime<'_> {
    fn step(&mut self, index: usize) -> Result<(), Stop> {
        let step = &self.batch.steps[index];
        match step.action {
            Action::Move => self.mouse_move(step),
            Action::Click => self.click(index, step, Button::Left, 1),
            Action::DoubleClick => self.click(index, step, Button::Left, 2),
            Action::RightClick => self.click(index, step, Button::Right, 1),
            Action::Scroll => self.scroll(index, step),
            Action::Press => self.press(step),
            Action::Type => self.type_text(index, step),
            Action::Open => self.open(step),
            Action::Wait => self.wait(step),
            // 표시는 호출 쪽이 그린다(`marks.rs`) — 입력이 없다.
            Action::Label | Action::Box | Action::Line => Ok(()),
        }
    }

    /// 모든 입력 직전 — 순서 고정: 중지 → 개입 → 디스플레이 (STOP-1, ACT-7).
    fn preflight(&mut self) -> Result<(), Stop> {
        self.preflight_within(0)
    }

    /// `preflight` 와 같되 커서가 `drift` 픽셀까지 흔들린 것은 봐준다 — 커서 자리를 쓰지 않는 입력에만.
    fn preflight_within(&mut self, drift: i32) -> Result<(), Stop> {
        if (self.cancel)() {
            return Err(Stop::Cancelled);
        }
        self.watch.check_within(self.driver, drift)?;
        if self.driver.display()? != self.binding.display {
            return Err(Stop::DisplayChanged);
        }
        Ok(())
    }

    fn pointer_of(&self, step: &Step) -> Point {
        match step.at {
            Some((gx, gy)) => geometry::to_screen(&self.binding.display.grid, gx, gy),
            None => self.pointer,
        }
    }

    /// 점 위의 창이 자기 창·관리자 창이면 거부한다.
    fn check_point(&mut self, p: Point) -> Result<(), Stop> {
        let Some(window) = self.driver.window_at(p) else { return Ok(()) };
        check_window(self.driver, &window)?;
        self.note_unknown_integrity(&window);
        Ok(())
    }

    /// 권한 수준을 못 읽은 창은 막지 않되(일반 앱은 모두 읽힌다) 결과에 알린다 — 입력이 조용히 버려졌을 수 있다.
    /// 마우스뿐 아니라 키 입력(`type` · `press`)이 가는 창에도 같다(plan/41 Q-37).
    fn note_unknown_integrity(&mut self, window: &WindowRef) {
        if !self.integrity_note_added && self.driver.integrity(window) == Integrity::Unknown {
            self.integrity_note_added = true;
            self.notes.push(INTEGRITY_UNKNOWN_NOTE.to_string());
        }
    }

    /// 커서를 점으로 옮기고 정확히 그 점인지 확인한다. 마우스 버튼이 눌려 있으면(끌기가 될 수 있다) 먼저 기다린다.
    fn approach(&mut self, p: Point) -> Result<(), Stop> {
        self.watch.wait_mouse_released(self.driver, self.cancel)?;
        self.check_point(p)?;
        // 곧 엔진이 커서를 옮기고, 옮긴 자리는 아래에서 정확히 확인한다.
        self.preflight_within(KEYBOARD_DRIFT_PX)?;
        self.driver.move_to(p)?;
        self.driver.pause(10);
        if self.driver.cursor()? != p {
            // 커서 이동은 한 번 더 해도 된다 — 클릭이 아니다.
            self.driver.move_to(p)?;
            self.driver.pause(10);
            if self.driver.cursor()? != p {
                return Err(Stop::UserTookOver);
            }
        }
        self.watch.moved_to(p);
        self.pointer = p;
        Ok(())
    }

    fn mouse_move(&mut self, step: &Step) -> Result<(), Stop> {
        let p = self.pointer_of(step);
        self.approach(p)
    }

    /// 고정된 대상이면 패치를 다시 찍어 기록과 비교한다 (ACT-2).
    ///
    /// 글자 입력 칸의 캐럿처럼 깜박이는 것이 패치 안에 있으면 한 번 찍어서는 위상이 맞지 않을 수 있다 —
    /// 깜박임 한 주기(약 1초)보다 조금 긴 시간 동안 다시 찍어 **한 번이라도 똑같으면** 같은 자리로 본다.
    /// 허용 오차는 두지 않는다(라벨 한 글자 바뀐 정도를 걸러내야 한다).
    fn patch_unchanged(&self, index: usize) -> Result<(), Stop> {
        let target = self.binding.targets.iter().find(|t| t.step == index).ok_or(Stop::TargetChanged)?;
        let start = self.driver.now_ms();
        loop {
            if self.driver.capture(Some(target.patch))?.bgra == target.pixels {
                return Ok(());
            }
            if (self.cancel)() {
                return Err(Stop::Cancelled);
            }
            if self.driver.now_ms().saturating_sub(start) >= PATCH_RETRY_MS {
                return Err(Stop::TargetChanged);
            }
            self.driver.pause(PATCH_RETRY_STEP_MS);
        }
    }

    /// `patch_unchanged` 와 같되, 이 묶음이 앞에서 보낸 글자·키·휠이 화면을 바꾼 것이면 새 화면으로 다시 확인받는다.
    fn patch_unchanged_or_ask_again(&self, index: usize) -> Result<(), Stop> {
        let ours = || self.batch.steps[self.binding.from..index].iter().any(|s| matches!(s.action, Action::Type | Action::Press | Action::Scroll));
        match self.patch_unchanged(index) {
            Err(Stop::TargetChanged) if ours() => Err(Stop::NeedsApproval { from: index }),
            other => other,
        }
    }

    /// 앞 단계가 화면을 바꿨다 — 새 승인을 요청한다. 뒤에 키 입력이 남았으면 연 앱이 앞에 왔는지부터 본다: 다음 회차는
    /// 그때 앞에 있는 창에 묶이므로 여기서 놓치면 다른 앱에 글자가 들어간다.
    fn ask_again(&mut self, index: usize, p: Point) -> Result<(), Stop> {
        if self.batch.steps[index..].iter().any(|s| matches!(s.action, Action::Type | Action::Press)) {
            if let Some(check) = self.open_check.take() {
                self.await_opened(&check)?;
            }
        }
        self.check_point(p)?;
        Err(Stop::NeedsApproval { from: index })
    }

    /// 이 단계의 대상이 승인 때 기록한 화면에 고정되어 있는가 — 첫 화면 변화 단계까지는 고정, 그 뒤는 다시 승인받는다.
    fn is_pinned(&self, index: usize) -> bool {
        self.binding.first_change.is_some_and(|first| index <= first)
    }

    fn click(&mut self, index: usize, step: &Step, button: Button, count: u8) -> Result<(), Stop> {
        let p = self.pointer_of(step);
        if !self.is_pinned(index) {
            // 커서를 움직이기 전에 새 승인을 요청한다.
            return self.ask_again(index, p);
        }
        // 패치는 포인터를 옮기기 **전에** 비교한다 — 포인터가 올라가면 버튼이 강조(hover)되어 같은 자리인데도
        // 픽셀이 달라진다. 승인 때 기록한 것과 포인터가 오기 전의 화면이 같으면 같은 자리다(ACT-2).
        self.patch_unchanged_or_ask_again(index)?;
        self.approach(p)?;
        self.watch.wait_mouse_released(self.driver, self.cancel)?;
        self.preflight()?;
        // 토글류 컨트롤이면 누르기 전에 기대 상태를 정해 둔다(ACT-11).
        let toggle = (button == Button::Left && count == 1)
            .then(|| self.binding.targets.iter().find(|t| t.step == index))
            .flatten()
            .and_then(|t| Some((t.control.as_ref()?, t.window.as_ref()?)))
            .and_then(|(control, window)| Some((control.clone(), window.clone(), expected_state(control)?)));
        self.driver.click(button, count)?;
        self.key_target = None;
        self.settle = true;
        if let Some((control, window, expected)) = toggle {
            self.await_state(&control, &window, expected)?;
        }
        Ok(())
    }

    /// 클릭 뒤 최대 1초(100ms 간격) 컨트롤 상태가 기대대로 바뀌길 기다린다. **다시 누르지 않는다** — 토글을 두 번 누르면 원래대로 돌아간다.
    ///
    /// "사라졌다"(`ControlGone`)와 "제때 읽지 못했다"(그 밖의 오류)는 다르다. 느린 앱은 읽기가 시간 초과로 실패할 수 있는데,
    /// 그것을 사라짐으로 보고 검증을 건너뛰면 안 바뀐 토글이 성공으로 나간다 — 읽지 못하면 끝까지 다시 읽어 보고,
    /// 끝내 못 읽으면 검증하지 못했다고 알린다(눌린 토글은 되돌리지 않는다).
    fn await_state(&mut self, control: &Control, window: &WindowRef, expected: bool) -> Result<(), Stop> {
        let start = self.driver.now_ms();
        loop {
            let mut unreadable = false;
            match self.driver.control_state(control, window) {
                Ok(Some(now)) if now == expected => return Ok(()),
                Ok(_) => {}
                // 메뉴가 닫히는 등 정상일 수 있다 — 알리고 계속한다.
                Err(DesktopError::ControlGone) => {
                    self.notes.push("the clicked control is no longer on screen".into());
                    return Ok(());
                }
                Err(_) => unreadable = true,
            }
            if (self.cancel)() {
                return Err(Stop::Cancelled);
            }
            if self.driver.now_ms().saturating_sub(start) >= STATE_WAIT_MS {
                if unreadable {
                    self.notes.push(STATE_UNVERIFIED_NOTE.to_string());
                    return Ok(());
                }
                return Err(Stop::Uncertain);
            }
            self.driver.pause(STATE_POLL_MS);
        }
    }

    fn scroll(&mut self, index: usize, step: &Step) -> Result<(), Stop> {
        let dy = step.dy.unwrap_or(0);
        if step.at.is_some() {
            let p = self.pointer_of(step);
            if self.is_pinned(index) {
                self.patch_unchanged_or_ask_again(index)?;
            } else if self.binding.first_change.is_some_and(|first| index > first) {
                // 자리를 정한 휠은 클릭처럼 새 승인을 받는다(SCR-05).
                return self.ask_again(index, p);
            }
            self.approach(p)?;
        } else {
            // 위치 없는 스크롤은 승인 때의 커서 위치(또는 앞 단계가 둔 포인터)에서만 한다. 마우스로 카드를 허용하면 커서가 카드로
            // 가 있으므로 그 자리로 되돌린다. 실행 중에 사용자가 옮긴 것은 `approach` 의 확인이 멈춘다.
            self.approach(self.pointer)?;
        }
        self.preflight()?;
        self.driver.wheel(wheel_delta(dy))?;
        if self.batch.steps[index + 1..].iter().any(|s| matches!(s.action, Action::Press | Action::Type)) {
            self.await_scroll_end();
        }
        Ok(())
    }

    /// 뒤에 키 입력이 남은 휠 — 칸이 다 밀릴 때까지 기다리고, 같은 칸이면 옮겨 간 자리를 새 기준으로 삼는다(휠은 포커스를
    /// 옮기지 않는다). 자리를 보지 않는 비교는 여기서만 한다 — 그 뒤 포커스가 옮겨 간 다른 칸을 같은 칸으로 보지 않게.
    /// 다른 칸이거나 읽지 못했으면 기준을 그대로 두어 다음 키 확인이 멈춘다.
    fn await_scroll_end(&mut self) {
        let window = self.key_target.as_ref().map(|t| t.window.clone()).or_else(|| self.driver.foreground());
        let Some(window) = window else { return };
        self.driver.pause(SETTLE_MS);
        let start = self.driver.now_ms();
        // 읽히던 칸을 잠깐 못 읽은 것은 멈춘 것이 아니다 — 다시 읽힐 때까지 기다린다.
        let readable = self.key_target.as_ref().is_some_and(|t| t.field.is_some());
        let mut read = self.driver.field_read(&window);
        while !(self.cancel)() && self.driver.now_ms().saturating_sub(start) < SCROLL_WAIT_MS {
            self.driver.pause(SCROLL_POLL_MS);
            let before = std::mem::replace(&mut read, self.driver.field_read(&window));
            if read == before && !(readable && read == FieldRead::Unavailable) {
                break;
            }
        }
        if let (Some(target), FieldRead::Field(now)) = (self.key_target.as_mut(), read) {
            if target.field.as_ref().is_some_and(|seen| same_field_moved(seen, &now)) {
                target.field = Some(now);
            }
        }
    }

    /// 키는 고정된 창·칸에만 간다 (ACT-3). 대상은 묶음 시작 때, 또는 화면을 바꾸는 단계 직후에 한 번 정한다.
    fn keys_target_ok(&mut self) -> Result<(), Stop> {
        self.keys_target_ok_with(true)
    }

    /// `check_field` 가 거짓이면 UI Automation 칸 확인만 건너뛴다(창·포커스 확인은 그대로).
    fn keys_target_ok_with(&mut self, check_field: bool) -> Result<(), Stop> {
        let Some(target) = self.key_target.clone() else {
            if let Some(check) = self.open_check.take() {
                self.await_opened(&check)?;
            }
            if self.settle {
                self.driver.pause(SETTLE_MS);
                self.settle = false;
            }
            let window = self.driver.foreground().ok_or(Stop::TargetChanged)?;
            check_window(self.driver, &window)?;
            self.note_unknown_integrity(&window);
            let focus = self.driver.focused_control(&window);
            let field = settled_field(self.driver, &window);
            self.key_target = Some(KeyTarget { window, focus, field });
            return Ok(());
        };
        // 창 전환 중에는 앞 창이 순간적으로 없거나 다른 창일 수 있다 — 짧게 다시 본다.
        let start = self.driver.now_ms();
        let current = loop {
            match self.driver.foreground() {
                Some(window) if window.hwnd == target.window.hwnd => break window,
                _ if self.driver.now_ms().saturating_sub(start) >= FOREGROUND_GRACE_MS => return Err(Stop::TargetChanged),
                _ => self.driver.pause(FOREGROUND_POLL_MS),
            }
        };
        check_window(self.driver, &current)?;
        // 앱이 포커스를 알려 주지 않으면(None) 기록도 None 이어야 통과한다 — 약하게 하지 않는다.
        if self.driver.focused_control(&current) != target.focus {
            return Err(Stop::TargetChanged);
        }
        // UIA 로 같은 칸인지도 본다(P3) — 읽을 수 없어 `None` 이었다면 지금도 `None` 이어야 한다.
        if check_field {
            let same = match (&target.field, read_field_settled(self.driver, &current)) {
                (Some(seen), FieldRead::Field(now)) => same_field(seen, &now),
                (None, FieldRead::Absent | FieldRead::Unavailable) => true,
                _ => false,
            };
            if !same {
                return Err(Stop::TargetChanged);
            }
        }
        Ok(())
    }

    /// 연 앱이 앞에 오길 기다린다. 끝내 안 오면 키를 보내지 않는다.
    fn await_opened(&self, check: &OpenCheck) -> Result<(), Stop> {
        loop {
            if self.driver.foreground().is_some_and(|front| check.is_opened(&front)) {
                return Ok(());
            }
            if (self.cancel)() {
                return Err(Stop::Cancelled);
            }
            if self.driver.now_ms() >= check.until {
                return Err(Stop::AppNotSeen);
            }
            self.driver.pause(OPEN_POLL_MS);
        }
    }

    fn press(&mut self, step: &Step) -> Result<(), Stop> {
        self.keys_target_ok()?;
        self.preflight_within(KEYBOARD_DRIFT_PX)?;
        let chord = step.text.as_deref().unwrap_or("");
        let keys = chord_keys(chord).ok_or_else(|| Stop::Os("unsupported shortcut".into()))?;
        let mut held = HeldKeys { driver: self.driver, keys: Vec::new() };
        let mut failure = None;
        for key in keys {
            match self.driver.key_down(key) {
                Ok(()) => held.keys.push(key),
                Err(error) => {
                    failure = Some(Stop::from(error));
                    break;
                }
            }
        }
        // 성공해도 실패해도 누른 키는 역순으로 모두 뗀다 (ACT-10).
        let stuck = held.release();
        if failure.is_none() && !stuck.is_empty() {
            // 눌린 채 남은 키는 이어지는 입력을 바꾼다.
            return Err(Stop::Os(format!("a key may still be held down ({})", stuck.join("; "))));
        }
        self.notes.extend(stuck);
        failure.map_or(Ok(()), Err)
    }

    fn type_text(&mut self, index: usize, step: &Step) -> Result<(), Stop> {
        let units = type_units(step.text.as_deref().unwrap_or(""));
        let of = units.len();
        let mut sent = 0;
        let outcome = self.type_each(units, &mut sent);
        if outcome.is_err() && sent > 0 {
            self.partial = Some(Partial { step: index + 1, sent, of });
        }
        outcome
    }

    fn type_each(&mut self, units: Vec<super::driver::TypeUnit>, sent: &mut usize) -> Result<(), Stop> {
        // 칸 읽기는 첫 글자와 주기마다만 한다(D-06) — 5,000자를 글자마다 읽으면 느린 앱에서 한 시간이 걸린다.
        let mut next_field_check = 0u64;
        for unit in units {
            let before = self.driver.now_ms();
            let check = before >= next_field_check;
            self.keys_target_ok_with(check)?;
            if check {
                let spent = self.driver.now_ms().saturating_sub(before);
                next_field_check = self.driver.now_ms() + FIELD_CHECK_MS.max(spent.saturating_mul(FIELD_CHECK_SLOWDOWN));
            }
            if !self.field_note_added && self.key_target.as_ref().is_some_and(|t| t.field.is_none()) {
                self.field_note_added = true;
                self.notes.push(FIELD_UNVERIFIED_NOTE.to_string());
            }
            self.preflight_within(KEYBOARD_DRIFT_PX)?;
            self.driver.type_char(&unit)?;
            *sent += 1;
            self.driver.pause(TYPE_GAP_MS);
        }
        Ok(())
    }

    fn open(&mut self, step: &Step) -> Result<(), Stop> {
        let (_, app) = normalize_app(step.text.as_deref().unwrap_or("")).ok_or_else(|| Stop::Os("unknown app".into()))?;
        self.preflight_within(KEYBOARD_DRIFT_PX)?;
        let before = self.driver.foreground();
        let opened = self.driver.open_until(app, self.cancel);
        if (self.cancel)() {
            return Err(Stop::Cancelled);
        }
        let opened = opened?;
        self.key_target = None;
        self.settle = true;
        let expected: Vec<String> = opened.expect_exe.iter().map(|e| e.to_lowercase()).collect();
        let start = self.driver.now_ms();
        let unseen = |now: u64| Some(OpenCheck { before: before.clone(), expected: expected.clone(), until: now + OPEN_SEEN_MS });
        if expected.is_empty() {
            self.notes.push(OPEN_UNVERIFIED_NOTE.to_string());
            self.open_check = unseen(start);
            return Ok(());
        }
        let mut other_since: Option<u64> = None;
        loop {
            if (self.cancel)() {
                return Err(Stop::Cancelled);
            }
            let now = self.driver.now_ms();
            let front = self.driver.foreground();
            match front {
                Some(w) if expected.contains(&w.exe.to_lowercase()) => {
                    // 같은 창이 열기 전부터 앞에 있었으면 새 창·새 탭은 아직 안 떴을 수 있다.
                    self.open_check = unseen(now).filter(|check| !check.is_opened(&w));
                    return Ok(());
                }
                // 열기 전부터 앞에 있던 프로그램은 새 앱이 뜨는 동안 계속 앞에 있어도 된다.
                Some(w) if before.as_ref().is_none_or(|b| !b.exe.eq_ignore_ascii_case(&w.exe)) => {
                    let since = *other_since.get_or_insert(now);
                    if now.saturating_sub(since) >= OPEN_OTHER_MS {
                        return Err(Stop::TargetChanged);
                    }
                }
                _ => other_since = None,
            }
            if now.saturating_sub(start) >= OPEN_WAIT_MS {
                self.notes.push("the app did not come to the front in time".into());
                self.open_check = unseen(now);
                return Ok(());
            }
            self.driver.pause(OPEN_POLL_MS);
        }
    }

    fn wait(&mut self, step: &Step) -> Result<(), Stop> {
        let mut left = (step.seconds.unwrap_or(0.0) * 1000.0).round() as u64;
        while left > 0 {
            if (self.cancel)() {
                return Err(Stop::Cancelled);
            }
            self.watch.check_within(self.driver, KEYBOARD_DRIFT_PX)?;
            let slice = left.min(50);
            self.driver.pause(slice);
            left -= slice;
        }
        Ok(())
    }
}

/// `dy`(양수 = 아래, 화면 px 기준 요청)를 `WHEEL_DELTA`(120 = 한 칸, 양수 = 위) 단위로 — 부호가 반대다. 0 이 되지 않게 올린다.
pub fn wheel_delta(dy: i32) -> i32 {
    let scaled = (dy as i64 * 120 + 50 * dy.signum() as i64) / 100;
    let scaled = if scaled == 0 { dy.signum() as i64 } else { scaled };
    (-scaled) as i32
}

/// 실행 전후 화면이 눈에 띄게 바뀌었는가 (ACT-4). 긴 변 256 으로 줄인 프레임의 픽셀 차이 비율로 본다 —
/// 캐럿 깜박임(몇 픽셀)은 걸리지 않고 메뉴 열림·글자 입력은 걸린다.
pub fn screen_changed(before: &Frame, after: &Frame) -> bool {
    if (before.width, before.height) != (after.width, after.height) {
        return true;
    }
    let (w, h, a) = super::scale::downscale_to_rgb(before, 256);
    let (w2, h2, b) = super::scale::downscale_to_rgb(after, 256);
    if (w, h) != (w2, h2) {
        return true;
    }
    let total = (w as usize * h as usize).max(1);
    let differing = a
        .chunks_exact(3)
        .zip(b.chunks_exact(3))
        .filter(|(x, y)| x.iter().zip(y.iter()).map(|(p, q)| (*p as i32 - *q as i32).abs()).sum::<i32>() > 24)
        .count();
    differing as f64 / total as f64 >= 0.002
}

/// 깜박이는 캐럿으로 보는 폭(px) — 배율 300% 까지.
const CARET_PX: usize = 4;

/// 글자 하나만큼의 변화 — 바뀐 픽셀이 캐럿보다 넓게 퍼져 있는가. 크기가 다른 화면은 [`screen_changed`] 가 본다.
fn small_change(before: &Frame, after: &Frame, own: &[Rect]) -> bool {
    let row = before.width as usize * 4;
    if row == 0 || (before.width, before.height) != (after.width, after.height) {
        return false;
    }
    let hidden = |x: usize, y: usize| {
        let (x, y) = (x as i32, y as i32);
        own.iter().any(|r| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height)
    };
    let mut span: Option<(usize, usize)> = None;
    for (y, (a, b)) in before.bgra.chunks_exact(row).zip(after.bgra.chunks_exact(row)).enumerate() {
        if a == b {
            continue;
        }
        for (x, (p, q)) in a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate() {
            let differs = p[..3].iter().zip(&q[..3]).map(|(m, n)| u32::from(m.abs_diff(*n))).sum::<u32>() > 24;
            if differs && !hidden(x, y) {
                span = Some(span.map_or((x, x), |(left, right)| (left.min(x), right.max(x))));
            }
        }
    }
    span.is_some_and(|(left, right)| right - left >= CARET_PX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::contract::parse;
    use crate::desktop::driver::fake::{FakeCall, FakeDriver, FakeScript};
    use crate::desktop::driver::TypeUnit;
    use crate::desktop::guard::bind;
    use serde_json::json;

    /// 1000×1000 화면, 자기 창(왼쪽 절반)·메모장(오른쪽 위)·관리자 창(오른쪽 아래).
    fn script(extra: &str) -> FakeScript {
        let base = r#""display":{"primary":[0,0,1000,1000]},
            "windows":[
              {"hwnd":1,"pid":10,"exe":"connect-desktop.exe","own":true,"rect":[0,0,500,1000]},
              {"hwnd":2,"pid":20,"exe":"notepad.exe","rect":[500,0,500,500]},
              {"hwnd":3,"pid":30,"exe":"admin.exe","integrity":"higher","rect":[500,500,500,500]},
              {"hwnd":4,"pid":40,"exe":"WindowsTerminal.exe","rect":[0,0,0,0]}
            ],
            "foreground":[{"at":0,"value":2}],"focus":[{"at":0,"value":22}]"#;
        serde_json::from_str(&format!("{{{base}{}}}", if extra.is_empty() { String::new() } else { format!(",{extra}") })).unwrap()
    }

    fn batch(steps: serde_json::Value) -> Batch {
        parse(&json!({ "steps": steps })).unwrap()
    }

    fn go(driver: &FakeDriver, batch: &Batch) -> RunReport {
        let binding = bind(batch, driver).unwrap();
        run(batch, &binding, 0, driver, &|| false)
    }

    fn types(driver: &FakeDriver) -> Vec<TypeUnit> {
        driver.calls().into_iter().filter_map(|c| if let FakeCall::Type { unit } = c { Some(unit) } else { None }).collect()
    }

    fn clicks(driver: &FakeDriver) -> usize {
        driver.count(|c| matches!(c, FakeCall::Click { .. }))
    }

    /// 오른쪽 위 메모장 안에 컨트롤 하나 — (700,200) 이 중심.
    fn with_control(role: &str, state: &str, extra: &str) -> FakeDriver {
        let control = format!(
            r#""controls":[{{"id":"c1","rect":[650,150,100,100],"role":"{role}","name":"Dark mode","state":{state}{extra}}}]"#
        );
        FakeDriver::new(script(&control))
    }

    #[test]
    fn checkbox_click_waits_for_toggle() {
        let d = with_control("checkbox", "false", r#","flips_on_click":true"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r, RunReport { ran: 1, of: 1, stopped: None, notes: vec![], partial: None });
        assert_eq!(clicks(&d), 1);
    }

    #[test]
    fn checkbox_unchanged_stops_without_retry() {
        let d = with_control("checkbox", "false", "");
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }, { "action": "type", "text": "x", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::Uncertain));
        assert_eq!(r.ran, 0);
        assert_eq!(clicks(&d), 1, "토글을 두 번 누르면 원래대로 돌아간다 — 다시 누르지 않는다");
        assert!(types(&d).is_empty(), "다음 단계는 보내지 않는다");
    }

    #[test]
    fn radio_and_tab_expect_selected_and_unknown_state_is_not_checked() {
        let d = with_control("radio", "false", r#","flips_on_click":true"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, None);
        // 이미 선택된 라디오를 눌러도 기대 상태는 "선택됨" — 그대로라서 통과한다.
        let d = with_control("radio", "true", "");
        assert_eq!(go(&d, &b).stopped, None);
        // 상태를 알 수 없으면(패턴 없음) 확인하지 않는다 — 추정하지 않는다.
        let d = with_control("checkbox", "null", "");
        assert_eq!(go(&d, &b).stopped, None);
        // 일반 버튼은 상태가 없다.
        let d = with_control("button", "null", "");
        assert_eq!(go(&d, &b).stopped, None);
    }

    #[test]
    fn a_slow_state_read_is_retried_and_then_verified() {
        // 처음 두 번은 제때 읽지 못하지만(느린 앱) 곧 읽히고 상태가 바뀌어 있다 — 건너뛰지 않고 확인한다.
        let d = with_control("checkbox", "false", r#","flips_on_click":true,"unreadable_polls":2"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r, RunReport { ran: 1, of: 1, stopped: None, notes: vec![], partial: None });
    }

    #[test]
    fn a_slow_state_read_still_catches_an_unchanged_toggle() {
        let d = with_control("checkbox", "false", r#","unreadable_polls":2"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, Some(Stop::Uncertain), "읽을 수 있게 된 뒤 안 바뀌었으면 불확실이다");
    }

    #[test]
    fn a_state_that_never_becomes_readable_is_reported_as_unverified_not_gone() {
        let d = with_control("checkbox", "false", r#","flips_on_click":true,"unreadable_polls":9999"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None);
        assert_eq!(r.notes, vec![STATE_UNVERIFIED_NOTE.to_string()], "사라졌다는 문구가 아니라 검증하지 못했다는 안내");
    }

    #[test]
    fn a_control_that_vanishes_after_the_click_is_only_a_note() {
        let d = with_control("menu", "false", r#","gone_after_click":true"#);
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None);
        assert_eq!(r.notes, vec!["the clicked control is no longer on screen".to_string()]);
    }

    #[test]
    fn double_and_right_clicks_do_not_wait_for_a_toggle() {
        let d = with_control("checkbox", "false", "");
        let b = batch(json!([{ "action": "double_click", "x": 700, "y": 200, "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, None);
    }

    #[test]
    fn type_stops_when_focused_field_changes() {
        // 글자마다 15ms — 40ms 에 칸이 바뀐다. 칸 확인은 150ms 주기라 그 뒤 첫 확인에서 멈춘다.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"},{"at":40,"id":"f2"}]"#));
        let b = batch(json!([{ "action": "type", "text": "a".repeat(40), "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
        let typed = types(&d).len();
        assert!(typed > 0 && typed < 40, "{typed}");
        // 지연 한도: 바뀐 뒤 150ms(글자 약 10개) 안에 멈춘다.
        assert!(typed <= 14, "한 주기 안에 멈춰야 한다: {typed}");
    }

    /// plan/46 K-06: 입력할수록 커지는 칸과 잠깐 못 읽는 칸은 같은 칸이다.
    #[test]
    fn a_growing_or_briefly_unreadable_field_does_not_stop_typing() {
        let typing = batch(json!([{ "action": "type", "text": "a".repeat(40), "effect": "none" }]));
        for later in [r#"{"at":40,"id":"f1","rect":[10,80,300,60]}"#, r#"{"at":40,"id":"?"},{"at":250,"id":"f1","rect":[10,100,300,40]}"#] {
            let d = FakeDriver::new(script(&format!(r#""fields":[{{"at":0,"id":"f1","rect":[10,100,300,40]}},{later}]"#)));
            let r = go(&d, &typing);
            assert_eq!(r.stopped, None, "{later} {r:?}");
            assert_eq!(types(&d).len(), 40);
        }
        // 식별자 없는 칸(`…:`)은 자리까지 같아야 하고, 떨어진 자리의 같은 식별자는 다른 칸이다.
        for (id, rect) in [("7:1:", "[10,80,300,60]"), ("f1", "[10,500,300,40]")] {
            let d = FakeDriver::new(script(&format!(r#""fields":[{{"at":0,"id":"{id}","rect":[10,100,300,40]}},{{"at":40,"id":"{id}","rect":{rect}}}]"#)));
            assert_eq!(go(&d, &typing).stopped, Some(Stop::TargetChanged), "{id} {rect}");
        }
    }

    /// plan/46 K-07: 치던 중 멈추면 이미 보낸 글자 수를 알린다.
    #[test]
    fn a_stop_in_the_middle_of_typing_reports_what_was_already_sent() {
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"},{"at":40,"id":"f2"}]"#));
        let b = batch(json!([{ "action": "type", "text": "a".repeat(40), "effect": "none" }]));
        let r = go(&d, &b);
        let sent = types(&d).len();
        assert_eq!(r.partial, Some(Partial { step: 1, sent, of: 40 }));
        let out = crate::desktop::report::result_json(&b, &r, true, 0);
        assert_eq!(out["partial"]["charsSent"], sent);
        let detail = out["detail"].as_str().unwrap();
        assert!(detail.contains("during step 1") && detail.contains("type only the rest") && !detail.contains("before step 1"), "{detail}");
        // 한 글자도 보내기 전에 멈추면 부분 입력이 아니다.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":""},{"at":1,"id":"f2"}]"#));
        let r = run(&b, &crate::desktop::guard::bind_from(&b, &d, 0).unwrap(), 0, &d, &|| true);
        assert_eq!((r.partial, types(&d).len()), (None, 0));
    }

    #[test]
    fn type_after_click_rebinds_field() {
        // 클릭 때문에 포커스 칸이 f1 → f2 로 바뀐다 — 클릭 뒤에 새로 기록한 칸을 기준으로 끝까지 친다.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"},{"at":50,"id":"f2"}]"#));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "type", "text": "abcdefghij", "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(types(&d).len(), 10);
    }

    #[test]
    fn an_unreadable_field_must_stay_unreadable() {
        // 처음엔 읽을 수 없었는데(빈 id) 도중에 읽히기 시작해도 같은 칸이라고 볼 수 없다.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":""},{"at":40,"id":"f2"}]"#));
        let b = batch(json!([{ "action": "type", "text": "a".repeat(40), "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, Some(Stop::TargetChanged));
    }

    #[test]
    fn typing_into_an_unreadable_field_leaves_one_note() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "type", "text": "abc", "effect": "none" },
            { "action": "type", "text": "def", "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(r.notes.iter().filter(|n| n.as_str() == FIELD_UNVERIFIED_NOTE).count(), 1, "{:?}", r.notes);
        // 읽을 수 있는 칸이면 안내가 없다.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"}]"#));
        let r = go(&d, &batch(json!([{ "action": "type", "text": "abc", "effect": "none" }])));
        assert!(!r.notes.iter().any(|n| n == FIELD_UNVERIFIED_NOTE), "{:?}", r.notes);
    }

    #[test]
    fn typing_reads_the_field_by_time_not_per_character() {
        // 5,000자 — 글자마다 읽으면 5,000번이다. 15ms 간격이면 약 75초(가짜 시계) ÷ 150ms ≈ 500번.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"}]"#));
        let b = batch(json!([{ "action": "type", "text": "x".repeat(5000), "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(types(&d).len(), 5000);
        let reads = d.field_reads();
        assert!(reads > 100 && reads < 700, "글자 수(5000)가 아니라 시간에 비례해야 한다: {reads}");
    }

    #[test]
    fn a_slow_field_read_backs_off_so_typing_is_not_dominated_by_it() {
        // 칸 읽기 한 번이 800ms 라면 글자마다 읽는 것은 5,000자 × 0.8s ≈ 67분이다. 간격이 4배로 늘어 오버헤드는 약 20%.
        let d = FakeDriver::new(script(r#""fields":[{"at":0,"id":"f1"}],"field_cost_ms":800"#));
        let b = batch(json!([{ "action": "type", "text": "x".repeat(1000), "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert!(d.now_ms() < 40_000, "1000자가 가짜 시계로 {}ms — 칸 읽기가 지배한다", d.now_ms());
        assert!(d.field_reads() < 30, "{}", d.field_reads());
    }

    #[test]
    fn a_plain_batch_runs_to_the_end() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "type", "text": "hi", "effect": "none" },
            { "action": "press", "text": "tab", "effect": "none" },
            { "action": "scroll", "dy": 300, "effect": "none" },
            { "action": "wait", "seconds": 0.2, "effect": "none" }
        ]));
        let r = go(&d, &b);
        // 칸을 읽을 수 없는 대본이라 그 사실만 안내로 남는다.
        assert_eq!(r, RunReport { ran: 5, of: 5, stopped: None, notes: vec![FIELD_UNVERIFIED_NOTE.to_string()], partial: None });
        assert_eq!(clicks(&d), 1);
        assert_eq!(types(&d).len(), 2);
    }

    #[test]
    fn cancel_before_first_step_sends_nothing() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let binding = bind(&b, &d).unwrap();
        let r = run(&b, &binding, 0, &d, &|| true);
        assert_eq!(r.stopped, Some(Stop::Cancelled));
        assert_eq!(r.ran, 0);
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn cancel_between_characters_stops_typing() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "type", "text": "abcd", "effect": "none" }]));
        let binding = bind(&b, &d).unwrap();
        // 세 번째 글자 앞(시각 30ms)에서 중지
        let r = run(&b, &binding, 0, &d, &|| d.now_ms() >= 30);
        assert_eq!(r.stopped, Some(Stop::Cancelled));
        assert_eq!(types(&d).len(), 2);
    }

    #[test]
    fn user_key_mid_typing_stops() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":20,"kind":"key","vk":65}]"#));
        let b = batch(json!([{ "action": "type", "text": "abcd", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::UserTookOver));
        assert_eq!(types(&d).len(), 2);
    }

    #[test]
    fn display_change_stops() {
        let d = FakeDriver::new(script(r#""display_after":[{"at_ms":10,"primary":[0,0,800,600]}]"#));
        let b = batch(json!([
            { "action": "move", "x": 700, "y": 200, "effect": "none" },
            { "action": "move", "x": 710, "y": 210, "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::DisplayChanged));
        assert_eq!(r.ran, 1);
    }

    #[test]
    fn click_target_changed_stops_before_click() {
        // bind 가 A 를 찍고, 클릭 직전 재확인이 B 를 본다.
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
        assert_eq!(clicks(&d), 0);
        assert_eq!(d.count(|c| matches!(c, FakeCall::Move { .. })), 0, "화면이 달라졌으면 포인터도 옮기지 않는다(비교는 이동 전에 한다)");
    }

    #[test]
    fn a_blinking_patch_is_compared_again_until_it_matches() {
        // 캐럿이 깜박이듯 기록(A)과 다른 화면(B)이 한 번 보이고 곧 A 로 돌아온다.
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]},{"color":[1,1,1]}]"#));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(clicks(&d), 1);
    }

    #[test]
    fn a_patch_that_never_matches_stops_after_the_retry_window() {
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let start = d.now_ms();
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
        assert!(d.now_ms() - start >= PATCH_RETRY_MS, "다시 시도하는 시간을 채운 뒤에 멈춘다");
        assert_eq!(clicks(&d), 0);
    }

    #[test]
    fn later_click_needs_new_approval() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "click", "x": 800, "y": 300, "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::NeedsApproval { from: 1 }));
        assert_eq!(r.ran, 1);
        assert_eq!(clicks(&d), 1);
    }

    #[test]
    fn a_reapproved_click_runs_against_its_own_fresh_binding() {
        use crate::desktop::guard::bind_from;
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "click", "x": 800, "y": 300, "effect": "none" }
        ]));
        let fresh = bind_from(&b, &d, 1).unwrap();
        let r = run(&b, &fresh, 1, &d, &|| false);
        assert_eq!(r, RunReport { ran: 2, of: 2, stopped: None, notes: vec![], partial: None });
        assert_eq!(clicks(&d), 1, "두 번째 클릭만 나갔다");
    }

    #[test]
    fn keys_go_only_to_bound_window() {
        // 20ms 부터 앞 창이 터미널(4)로 바뀌어 머문다.
        let mut s = script("");
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":2},{"at":20,"value":4}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "type", "text": "abcdef", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
        assert!(types(&d).len() < 6);
    }

    #[test]
    fn brief_foreground_gap_is_tolerated() {
        // 30ms~130ms 동안 앞 창이 없다가 돌아온다 (400ms 유예 안).
        let mut s = script("");
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":2},{"at":30,"value":0},{"at":130,"value":2}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "type", "text": "abcdefgh", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(types(&d).len(), 8);
    }

    #[test]
    fn a_long_foreground_gap_stops() {
        let mut s = script("");
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":2},{"at":30,"value":0},{"at":1000,"value":2}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "type", "text": "abcdefgh", "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, Some(Stop::TargetChanged));
    }

    #[test]
    fn focus_none_must_stay_none() {
        let mut s = script("");
        s.focus = serde_json::from_str(r#"[{"at":50,"value":22}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "type", "text": "abcdef", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
    }

    #[test]
    fn chord_releases_in_reverse_on_success() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "press", "text": "primary+shift+s", "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, None);
        let keys: Vec<(bool, u16)> = d
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                FakeCall::KeyDown { key } => Some((true, key.vk)),
                FakeCall::KeyUp { key } => Some((false, key.vk)),
                _ => None,
            })
            .collect();
        assert_eq!(keys, vec![(true, 0x11), (true, 0x10), (true, 0x53), (false, 0x53), (false, 0x10), (false, 0x11)]);
    }

    #[test]
    fn chord_releases_pressed_keys_on_failure() {
        let d = FakeDriver::new(script(r#""fail_key_down_at":2"#));
        let b = batch(json!([{ "action": "press", "text": "primary+shift+s", "effect": "none" }]));
        let r = go(&d, &b);
        assert!(matches!(r.stopped, Some(Stop::Os(_))));
        let ups: Vec<u16> = d.calls().into_iter().filter_map(|c| if let FakeCall::KeyUp { key } = c { Some(key.vk) } else { None }).collect();
        assert_eq!(ups, vec![0x10, 0x11], "누른 둘만, 역순");
    }

    #[test]
    fn no_retry_after_send_failure() {
        // 이동은 통과하고 클릭만 막힌다 — 클릭은 정확히 한 번 시도되고 멈춘다.
        let d = FakeDriver::new(script(r#""fail_click":true"#));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert!(matches!(r.stopped, Some(Stop::Os(ref m)) if m.contains("administrator")), "{r:?}");
        assert_eq!(clicks(&d), 1);
        assert_eq!(r.ran, 0);
    }

    #[test]
    fn a_blocked_mouse_move_stops_without_clicking() {
        let d = FakeDriver::new(script(r#""fail_send":true"#));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let r = go(&d, &b);
        assert!(matches!(r.stopped, Some(Stop::Os(_))), "{r:?}");
        assert_eq!(clicks(&d), 0);
        assert_eq!(d.count(|c| matches!(c, FakeCall::Move { .. })), 1, "실패한 이동을 되풀이하지 않는다");
    }

    #[test]
    fn elevated_window_stops_before_click() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 800, "effect": "none" }]));
        // bind 가 이미 거부한다 — 입력은 0.
        assert_eq!(bind(&b, &d), Err(Stop::ElevatedWindow));
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn a_window_with_unknown_integrity_is_not_blocked_but_the_result_says_so() {
        // 일반 앱은 모두 권한 수준이 읽힌다. 못 읽은(보호 프로세스 등) 창은 정상 앱을 막지 않으려 통과시키되 결과에 알린다.
        let mut s = script("");
        s.windows[1].integrity = "unknown".into();
        let d = FakeDriver::new(s);
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "scroll", "dy": 3, "effect": "none" },
            { "action": "scroll", "dy": 3, "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(r.notes.iter().filter(|n| n.as_str() == INTEGRITY_UNKNOWN_NOTE).count(), 1, "한 번만 알린다: {:?}", r.notes);
        // 읽힌 일반 창에서는 안내가 없다.
        let d = FakeDriver::new(script(""));
        let r = go(&d, &batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }])));
        assert!(!r.notes.iter().any(|n| n == INTEGRITY_UNKNOWN_NOTE), "{:?}", r.notes);
    }

    #[test]
    fn keystrokes_into_a_window_with_unknown_integrity_say_so_too() {
        // 키 입력(`type`)이 가는 창도 마우스와 같다 — 막지 않되 한 번 알린다(plan/41 Q-37).
        let mut s = script("");
        s.windows[1].integrity = "unknown".into();
        let d = FakeDriver::new(s);
        let r = go(&d, &batch(json!([{ "action": "type", "text": "abc", "effect": "none" }])));
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(r.notes.iter().filter(|n| n.as_str() == INTEGRITY_UNKNOWN_NOTE).count(), 1, "{:?}", r.notes);
        let d = FakeDriver::new(script(""));
        let r = go(&d, &batch(json!([{ "action": "type", "text": "abc", "effect": "none" }])));
        assert!(!r.notes.iter().any(|n| n == INTEGRITY_UNKNOWN_NOTE), "{:?}", r.notes);
    }

    #[test]
    fn own_window_click_is_refused() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "click", "x": 100, "y": 100, "effect": "none" }]));
        assert_eq!(bind(&b, &d), Err(Stop::OwnWindow));
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn a_window_that_turns_elevated_after_bind_still_stops_the_click() {
        // 승인 뒤 같은 자리에 관리자 창이 뜬 경우 — 실행기가 입력 전에 다시 본다.
        let calm = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]));
        let binding = bind(&b, &calm).unwrap();
        let mut s = script("");
        s.windows[1].integrity = "higher".into();
        let d = FakeDriver::new(s);
        let r = run(&b, &binding, 0, &d, &|| false);
        assert_eq!(r.stopped, Some(Stop::ElevatedWindow));
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn open_waits_for_expected_app() {
        // 열기 전 앞 창은 터미널(4) — 300ms 뒤 메모장이 앞으로 온다.
        let mut s = script(r#""open_brings":{"exe":"notepad.exe","after_ms":300},"open_expect":["notepad.exe"]"#);
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":4}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(d.count(|c| matches!(c, FakeCall::Open { .. })), 1);
        assert!(r.notes.is_empty());
        assert!(d.now_ms() >= 300);
    }

    #[test]
    fn open_other_app_in_front_stops() {
        // 열기 전 앞 창은 터미널(4). 기대는 메모장인데 관리자 아닌 다른 프로그램(admin.exe 대신 notepad 아님)이 500ms 앞에 선다.
        let mut s = script(r#""open_brings":{"exe":"admin.exe","after_ms":10},"open_expect":["notepad.exe"]"#);
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":4}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::TargetChanged));
    }

    #[test]
    fn open_without_an_expected_program_says_it_could_not_verify() {
        let d = FakeDriver::new(script(""));
        let r = go(&d, &batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }])));
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(r.notes, vec![OPEN_UNVERIFIED_NOTE.to_string()]);
    }

    #[test]
    fn open_that_never_arrives_continues_with_a_note() {
        let mut s = script(r#""open_expect":["notepad.exe"]"#);
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":4}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None);
        assert_eq!(r.notes.len(), 1);
    }

    /// 앞 창은 터미널(4) — 앱이 떴는지 확인하지 못했고 앞 창도 그대로면 다음 키를 보내지 않는다.
    #[test]
    fn keys_after_an_open_that_was_not_seen_go_nowhere() {
        let typed_into = |extra: &str, front: isize, steps: serde_json::Value| {
            let mut s = script(extra);
            s.foreground = serde_json::from_str(&format!(r#"[{{"at":0,"value":{front}}}]"#)).unwrap();
            s.windows.push(serde_json::from_str(r#"{"hwnd":5,"pid":21,"exe":"notepad.exe","title":"old.txt","rect":[0,0,0,0]}"#).unwrap());
            let d = FakeDriver::new(s);
            let r = go(&d, &batch(steps));
            (r.stopped.as_ref().map(Stop::code), r.ran, types(&d).len(), d.count(|c| matches!(c, FakeCall::KeyDown { .. })))
        };
        let open = || json!({ "action": "open", "text": "notepad", "effect": "none" });
        let text = || json!({ "action": "type", "text": "abc", "effect": "none" });
        let enter = || json!({ "action": "press", "text": "enter", "effect": "none" });
        let brings = |ms: u32| format!(r#""open_brings":{{"exe":"notepad.exe","after_ms":{ms}}}"#);
        // 어떤 프로그램이 떠야 하는지 모르는 앱.
        assert_eq!(typed_into("", 4, json!([open(), text()])), (Some("app-not-seen"), 1, 0, 0), "앱이 안 떴다");
        assert_eq!(typed_into("", 4, json!([open(), enter()])), (Some("app-not-seen"), 1, 0, 0), "앱이 안 떴다");
        assert_eq!(typed_into(&brings(1_500), 4, json!([open(), text()])), (None, 2, 3, 0), "늦게 떴다");
        // 아는 앱인데 제때 앞으로 오지 않았다.
        let expect = r#""open_expect":["notepad.exe"]"#;
        assert_eq!(typed_into(expect, 4, json!([open(), text()])), (Some("app-not-seen"), 1, 0, 0), "5초 안에 안 떴다");
        assert_eq!(typed_into(&format!("{},{expect}", brings(6_000)), 4, json!([open(), text()])), (None, 2, 3, 0), "조금 늦게 떴다");
        // 같은 프로그램의 다른 문서가 이미 앞에 있다.
        assert_eq!(typed_into(expect, 5, json!([open(), text()])), (Some("app-not-seen"), 1, 0, 0), "열려 있던 문서에 치지 않는다");
        assert_eq!(typed_into(&format!("{},{expect}", brings(1_000)), 5, json!([open(), text()])), (None, 2, 3, 0), "새 창이 떴다");
        // 사이에 클릭·휠이 있어도 같다 — 새 승인을 요청하면 다음 회차가 지금 앞에 있는 창에 묶인다.
        for action in ["click", "scroll"] {
            let between = || json!({ "action": action, "x": 800, "y": 300, "dy": if action == "scroll" { json!(100) } else { json!(null) }, "effect": "none" });
            assert_eq!(typed_into("", 4, json!([open(), between(), text()])), (Some("app-not-seen"), 1, 0, 0), "{action}: 앱이 안 떴다");
            assert_eq!(typed_into(&brings(1_000), 4, json!([open(), between(), text()])), (Some("needs-approval"), 1, 0, 0), "{action}: 떴다");
            assert_eq!(typed_into("", 4, json!([open(), between()])), (Some("needs-approval"), 1, 0, 0), "{action}: 뒤에 키가 없다");
        }
        // 키가 없는 묶음은 지금처럼 안내만 남긴다.
        assert_eq!(typed_into("", 4, json!([open(), { "action": "wait", "seconds": 0.1, "effect": "none" }])), (None, 2, 0, 0));
    }

    /// 여는 동안 중지하면 그 뒤로 넘어가지 않는다.
    #[test]
    fn a_stop_while_opening_ends_the_batch() {
        let d = FakeDriver::new(script(r#""open_expect":["notepad.exe"]"#));
        let b = batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }, { "action": "type", "text": "a", "effect": "none" }]));
        let binding = bind(&b, &d).unwrap();
        let opened = || d.count(|c| matches!(c, FakeCall::Open { .. })) > 0;
        let r = run(&b, &binding, 0, &d, &opened);
        assert_eq!((r.stopped, r.ran, types(&d).len()), (Some(Stop::Cancelled), 0, 0));
    }

    /// 입력 때문에 클릭 자리의 화면이 달라졌으면 실패가 아니라 새 화면으로 다시 확인한다.
    #[test]
    fn a_click_after_typing_is_checked_again_instead_of_failing() {
        let stopped = |steps: serde_json::Value| {
            let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]}],"frames_after_input":[{"color":[9,9,9]}]"#));
            let r = go(&d, &batch(steps));
            (r.stopped, r.ran, clicks(&d))
        };
        let click = || json!({ "action": "click", "x": 700, "y": 200, "effect": "none" });
        for before in [
            json!({ "action": "type", "text": "a", "effect": "none" }),
            json!({ "action": "press", "text": "tab", "effect": "none" }),
            json!({ "action": "scroll", "x": 800, "y": 300, "dy": 100, "effect": "none" }),
        ] {
            assert_eq!(stopped(json!([before, click()])), (Some(Stop::NeedsApproval { from: 1 }), 1, 0), "{before}");
        }
        // 앞에 입력이 없었으면 다른 무언가가 화면을 바꾼 것이다 — 지금처럼 멈춘다.
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let r = go(&d, &batch(json!([{ "action": "move", "x": 800, "y": 300, "effect": "none" }, click()])));
        assert_eq!((r.stopped, clicks(&d)), (Some(Stop::TargetChanged), 0));
    }

    #[test]
    fn crlf_types_one_enter() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "type", "text": "a\r\nb", "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, None);
        assert_eq!(types(&d), vec![TypeUnit::Units(vec![0x61]), TypeUnit::Enter, TypeUnit::Units(vec![0x62])]);
    }

    #[test]
    fn surrogate_pair_is_one_type_call() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([{ "action": "type", "text": "😀", "effect": "none" }]));
        assert_eq!(go(&d, &b).stopped, None);
        assert_eq!(types(&d), vec![TypeUnit::Units(vec![0xD83D, 0xDE00])]);
    }

    #[test]
    fn keys_after_a_click_never_go_to_an_own_window_in_front() {
        // 클릭 뒤에도 앞 창이 자기 창(1)이면 입력이 나가면 안 된다 — 키 대상 확정 때 OwnWindow.
        let mut s = script("");
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":1}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "type", "text": "x", "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, Some(Stop::OwnWindow));
        assert_eq!(types(&d).len(), 0);
        assert_eq!(clicks(&d), 1);
    }

    #[test]
    fn keys_after_a_click_follow_the_window_that_comes_to_the_front() {
        // 클릭 전 앞 창은 자기 창(1) — 클릭 뒤 메모장(2)이 앞에 온다. 키 대상은 클릭 뒤 앞 창이다.
        let mut s = script("");
        s.foreground = serde_json::from_str(r#"[{"at":0,"value":1},{"at":5,"value":2}]"#).unwrap();
        let d = FakeDriver::new(s);
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "type", "text": "xy", "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(types(&d).len(), 2);
    }

    #[test]
    fn positionless_scroll_after_a_click_scrolls_where_the_click_left_the_pointer() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "scroll", "dy": 120, "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { delta: -144 })), 1);
    }

    /// SCR-05: 화면을 바꾼 뒤의 위치 있는 scroll 은 새 화면을 승인받는다(dry-run 의 `reapproval` 과 같다).
    #[test]
    fn a_positioned_scroll_after_the_screen_changed_needs_approval_again() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" }
        ]));
        let r = go(&d, &b);
        assert_eq!((r.stopped, r.ran), (Some(Stop::NeedsApproval { from: 1 }), 1));
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { .. })), 0);
        // 앞에 화면을 바꾸는 단계가 없으면 그대로 돌린다.
        let d = FakeDriver::new(script(""));
        let alone = batch(json!([{ "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" }]));
        assert_eq!(go(&d, &alone).stopped, None);
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { .. })), 1);
    }

    /// L5: 다시 승인받은 scroll 뒤의 클릭은 새 화면을 또 승인받는다 — 휠 전의 화면에 고정해 `target-changed` 로 멈추지 않는다.
    #[test]
    fn a_click_after_a_reapproved_scroll_asks_again_instead_of_failing() {
        use crate::desktop::guard::bind_from;
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" },
            { "action": "click", "x": 700, "y": 300, "effect": "none" }
        ]));
        // 휠을 돌리면 화면이 바뀐다.
        let d = FakeDriver::new(script(r#""frames_after_input":[{"color":[9,9,9]}]"#));
        let fresh = bind_from(&b, &d, 1).unwrap();
        let r = run(&b, &fresh, 1, &d, &|| false);
        assert_eq!((r.stopped.clone(), r.ran), (Some(Stop::NeedsApproval { from: 2 }), 2), "{r:?}");
        assert_eq!((d.count(|c| matches!(c, FakeCall::Wheel { .. })), clicks(&d)), (1, 0));
        // 승인 뒤 실행 전에 화면이 정말 바뀌었으면 휠도 보내지 않는다.
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let fresh = bind_from(&b, &d, 1).unwrap();
        let r = run(&b, &fresh, 1, &d, &|| false);
        assert_eq!((r.stopped.clone(), r.ran), (Some(Stop::TargetChanged), 1), "{r:?}");
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { .. })), 0);
        // 뒤에 클릭이 없으면 이어지는 scroll 을 다시 묻지 않는다.
        let b = batch(json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" },
            { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" }
        ]));
        let d = FakeDriver::new(script(r#""frames_after_input":[{"color":[9,9,9]}]"#));
        let fresh = bind_from(&b, &d, 1).unwrap();
        let r = run(&b, &fresh, 1, &d, &|| false);
        assert_eq!((r.stopped.clone(), r.ran), (None, 3), "{r:?}");
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { .. })), 2);
    }

    /// L5: 휠은 포커스를 옮기지 않고 칸의 자리만 옮긴다 — 같은 칸이면 이어서 입력하고, 다른 칸이면 멈춘다.
    #[test]
    fn typing_after_a_wheel_follows_the_same_field_to_its_new_place() {
        use crate::desktop::guard::bind_from;
        let typed = |steps: serde_json::Value, from: usize, before: &str, after: &str, rect: &str| {
            let b = batch(steps);
            let fields = format!(
                r#""fields":[{{"at":0,"id":"{before}","rect":[600,300,200,30]}},{{"at":5,"id":"{after}","rect":{rect}}}]"#
            );
            let d = FakeDriver::new(script(&fields));
            let fresh = bind_from(&b, &d, from).unwrap();
            let r = run(&b, &fresh, from, &d, &|| false);
            (r.stopped, types(&d).len())
        };
        let click = json!({ "action": "click", "x": 700, "y": 200, "effect": "none" });
        let scroll = json!({ "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" });
        let text = json!({ "action": "type", "text": "hi", "effect": "none" });
        let (moved, wider) = ("[600,120,200,30]", "[600,120,300,30]");
        // 클릭 뒤의 scroll 에서 다시 승인받은 경우와, 처음부터 scroll 로 시작하는 묶음.
        for (steps, from) in [(json!([click, scroll, text]), 1), (json!([scroll, text]), 0)] {
            let go = |before: &str, after: &str, rect: &str| typed(steps.clone(), from, before, after, rect);
            assert_eq!(go("1:50004:memo", "1:50004:memo", moved), (None, 2));
            assert_eq!(go("1:50004:memo", "1:50004:other", moved), (Some(Stop::TargetChanged), 0));
            // 식별자를 주지 않는 앱은 크기까지 같아야 한다.
            assert_eq!(go("1:50004:", "1:50004:", moved), (None, 2));
            assert_eq!(go("1:50004:", "1:50004:", wider), (Some(Stop::TargetChanged), 0));
        }
        // 휠이 없으면 자리가 바뀐 칸에 입력하지 않는다.
        let wait = json!({ "action": "wait", "seconds": 0.1, "effect": "none" });
        assert_eq!(typed(json!([wait, text]), 0, "1:50004:memo", "1:50004:memo", moved), (Some(Stop::TargetChanged), 0));
    }

    /// L2: 밀림이 끝난 뒤에는 칸의 자리까지 본다 — 휠 뒤에 포커스가 다른 칸으로 옮겨 가면 멈춘다. 이 앱은 식별자를 주지 않는다.
    #[test]
    fn a_wheel_does_not_loosen_the_field_check_of_later_steps() {
        let step = |action: &str, text: &str| json!({ "action": action, "text": text, "effect": "none" });
        let scroll = json!({ "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" });
        let wait = |seconds: f64| json!({ "action": "wait", "seconds": seconds, "effect": "none" });
        let long = "x".repeat(200);
        // (휠 뒤의 단계, 같은 크기의 다른 칸으로 옮겨 간 시각, 그때까지 보낸 글자 수의 범위)
        for (after, moved_at, sent) in [
            (vec![step("type", "a"), wait(2.0), step("type", "b")], 1_000, 1..2),
            (vec![step("press", "tab"), wait(0.5), step("type", "b")], 500, 0..1),
            (vec![step("open", "notepad"), step("type", &long)], 800, 1..200),
        ] {
            let mut s = script(&format!(
                r#""open_brings":{{"exe":"notepad.exe","after_ms":100}},"open_expect":["notepad.exe"],
                   "fields":[{{"at":0,"id":"1:50004:","rect":[600,300,200,30]}},{{"at":{moved_at},"id":"1:50004:","rect":[600,120,200,30]}}]"#
            ));
            if after[0]["action"] == "open" {
                s.foreground = serde_json::from_str(r#"[{"at":0,"value":4}]"#).unwrap();
            }
            let d = FakeDriver::new(s);
            let r = go(&d, &batch(json!([vec![scroll.clone()], after.clone()].concat())));
            assert_eq!(r.stopped, Some(Stop::TargetChanged), "{after:?} {r:?}");
            assert!(sent.contains(&types(&d).len()), "{after:?}: {}", types(&d).len());
        }
    }

    /// 부드러운 스크롤은 곧바로 끝나지 않는다 — 다 밀린 자리를 기준으로 삼아 긴 글을 끝까지 넣는다.
    #[test]
    fn typing_waits_until_the_scroll_animation_is_over() {
        let fields: Vec<String> = [(0, 300), (150, 260), (250, 200), (350, 130), (450, 120)]
            .iter()
            .map(|(at, y)| format!(r#"{{"at":{at},"id":"1:50004:","rect":[600,{y},200,30]}}"#))
            .collect();
        let d = FakeDriver::new(script(&format!(r#""fields":[{}]"#, fields.join(","))));
        let r = go(&d, &batch(json!([
            { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" },
            { "action": "type", "text": "x".repeat(100), "effect": "none" }
        ])));
        assert_eq!((r.stopped, types(&d).len()), (None, 100));
    }

    /// 밀리는 동안 잠깐 못 읽은 것을 다 밀린 것으로 보지 않는다. 처음부터 읽을 수 없는 칸이면 더 기다리지 않는다.
    #[test]
    fn a_field_unreadable_while_scrolling_is_waited_for() {
        let typed = |fields: &str| {
            let d = FakeDriver::new(script(&format!(r#""fields":[{fields}]"#)));
            let r = go(&d, &batch(json!([
                { "action": "scroll", "x": 700, "y": 300, "dy": 120, "effect": "none" },
                { "action": "type", "text": "hi", "effect": "none" }
            ])));
            (r.stopped, types(&d).len(), d.now_ms())
        };
        let (stopped, sent, _) = typed(
            r#"{"at":0,"id":"1:50004:memo","rect":[600,300,200,30]},{"at":100,"id":"?"},{"at":700,"id":"1:50004:memo","rect":[600,120,200,30]}"#,
        );
        assert_eq!((stopped, sent), (None, 2));
        let (stopped, sent, took) = typed(r#"{"at":0,"id":"?"}"#);
        assert_eq!((stopped, sent), (None, 2));
        assert!(took < 1_500, "{took}ms");
    }

    #[test]
    fn positionless_scroll_requires_the_approved_cursor_position() {
        let mut s = script("");
        s.cursor = [700, 200];
        let calm = FakeDriver::new(s.clone());
        let b = batch(json!([{ "action": "scroll", "dy": 300, "effect": "none" }]));
        let binding = bind(&b, &calm).unwrap();
        // 마우스로 카드를 허용하느라 커서가 옮겨 가 있다 — 승인한 자리로 되돌려 굴린다.
        let mut moved = s.clone();
        moved.cursor = [720, 220];
        let d = FakeDriver::new(moved);
        assert_eq!(run(&b, &binding, 0, &d, &|| false).stopped, None);
        assert_eq!(d.cursor().unwrap(), Point { x: 700, y: 200 });
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { delta: -360 })), 1);
        // 사용자가 커서를 쥐고 있으면(되돌려도 그 자리가 아니면) 굴리지 않는다.
        let mut held = s;
        held.user = serde_json::from_value(json!([{ "at_ms": 0, "kind": "cursor", "to": [720, 220] }])).unwrap();
        let d = FakeDriver::new(held);
        assert_eq!(run(&b, &binding, 0, &d, &|| false).stopped, Some(Stop::UserTookOver));
        assert_eq!(d.count(|c| matches!(c, FakeCall::Wheel { .. })), 0);
        let ok = run(&b, &binding, 0, &calm, &|| false);
        assert_eq!(ok.stopped, None);
        assert_eq!(calm.count(|c| matches!(c, FakeCall::Wheel { delta: -360 })), 1);
    }

    /// 글을 치거나 기다리는 동안 마우스가 2px 까지 흔들린 것은 개입이 아니다. 클릭한 뒤의 확인은 지금처럼 0px 이다.
    #[test]
    fn a_trembling_mouse_does_not_stop_typing_but_a_moved_one_does() {
        let steps = json!([
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "wait", "seconds": 0.5, "effect": "none" },
            { "action": "type", "text": "abc", "effect": "none" },
            { "action": "press", "text": "enter", "effect": "none" }
        ]);
        for (px, stopped) in [(1, None), (2, None), (3, Some(Stop::UserTookOver))] {
            let user = format!(r#""user":[{{"at_ms":200,"kind":"cursor","to":[{},200]}}]"#, 700 + px);
            let d = FakeDriver::new(script(&user));
            let r = go(&d, &batch(steps.clone()));
            assert_eq!(r.stopped, stopped, "{px}px");
            assert_eq!(types(&d).len(), if stopped.is_none() { 3 } else { 0 }, "{px}px");
        }
        // 클릭 자리는 1px 도 봐주지 않는다.
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"cursor","to":[701,200]}]"#));
        assert_eq!(go(&d, &batch(json!([{ "action": "click", "x": 700, "y": 200, "effect": "none" }]))).stopped, Some(Stop::UserTookOver));
        assert_eq!(clicks(&d), 0);
    }

    #[test]
    fn a_key_that_cannot_be_released_stops_the_batch() {
        let steps = json!([{ "action": "press", "text": "ctrl+s", "effect": "none" }, { "action": "type", "text": "x", "effect": "none" }]);
        // 한 번 실패한 떼기는 다시 떼면 된다.
        let d = FakeDriver::new(script(r#""fail_key_ups":1"#));
        assert_eq!(go(&d, &batch(steps.clone())).stopped, None);
        let d = FakeDriver::new(script(r#""fail_key_ups":9"#));
        let r = go(&d, &batch(steps));
        assert!(matches!(&r.stopped, Some(Stop::Os(why)) if why.contains("held down")), "{r:?}");
        assert!(types(&d).is_empty(), "눌린 키가 남은 채 글을 치지 않는다");
    }

    #[test]
    fn a_dry_run_does_not_call_marks_over_connect_code_blocked() {
        let d = FakeDriver::new(script(""));
        let b = batch(json!([
            { "action": "label", "x": 100, "y": 100, "text": "여기", "effect": "none" },
            { "action": "click", "x": 700, "y": 200, "effect": "none" }
        ]));
        let binding = bind(&b, &d).unwrap();
        let steps = simulate(&b, &binding, &[None, None], AskBefore::Matters, &d);
        assert!(steps[0]["blockedBy"].is_null(), "{}", steps[0]);
    }

    /// 짧은 글은 화면의 0.2% 에 못 미친다 — 글을 보낸 실행에서만 글자 하나의 변화를 본다.
    #[test]
    fn one_typed_character_is_a_change_and_a_blinking_caret_is_not() {
        let screen = |rects: &[Rect]| {
            frame(1920, 1080, |x, y| {
                let ink = rects.iter().any(|r| x as i32 >= r.x && (x as i32) < r.x + r.width && y as i32 >= r.y && (y as i32) < r.y + r.height);
                if ink { [0, 0, 0] } else { [255, 255, 255] }
            })
        };
        let at = |x, width| Rect { x, y: 500, width, height: 16 };
        let (blank, letter, caret) = (screen(&[]), screen(&[at(400, 8)]), screen(&[at(400, 2)]));
        let typed = batch(json!([{ "action": "type", "text": "a", "effect": "none" }]));
        let clicked = batch(json!([{ "action": "click", "x": 1, "y": 1, "effect": "none" }]));
        let done = RunReport { ran: 1, of: 1, stopped: None, notes: vec![], partial: None };
        assert!(!screen_changed(&blank, &letter), "예전 기준으로는 보이지 않는다");
        assert!(done.changed_screen(&typed, 0, &blank, &letter, &[]));
        assert!(!done.changed_screen(&typed, 0, &blank, &caret, &[]), "캐럿 깜박임");
        assert!(!done.changed_screen(&clicked, 0, &blank, &letter, &[]), "클릭은 강조 효과를 변화로 세지 않는다");
        assert!(!done.changed_screen(&typed, 0, &blank, &letter, &[at(390, 100)]), "Connect Code 창 안의 변화");
        let none = RunReport { ran: 0, ..done };
        assert!(!none.changed_screen(&typed, 0, &blank, &letter, &[]), "보내지 않은 글은 셈하지 않는다");
    }

    #[test]
    fn wheel_delta_flips_the_sign_and_never_rounds_to_zero() {
        assert_eq!(wheel_delta(300), -360);
        assert_eq!(wheel_delta(-300), 360);
        assert_eq!(wheel_delta(1), -1);
        assert_eq!(wheel_delta(-1), 1);
        assert_eq!(wheel_delta(3000), -3600);
    }

    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Frame {
        let mut bgra = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                bgra.extend_from_slice(&[b, g, r, 255]);
            }
        }
        Frame { width: w, height: h, bgra }
    }

    #[test]
    fn same_frame_is_unchanged() {
        let a = frame(256, 128, |_, _| [30, 40, 50]);
        let b = frame(256, 128, |_, _| [30, 40, 50]);
        assert!(!screen_changed(&a, &b));
    }

    #[test]
    fn caret_blink_is_unchanged() {
        let a = frame(512, 256, |_, _| [240, 240, 240]);
        let b = frame(512, 256, |x, y| if (100..103).contains(&x) && (100..112).contains(&y) { [0, 0, 0] } else { [240, 240, 240] });
        assert!(!screen_changed(&a, &b));
    }

    #[test]
    fn menu_open_is_changed() {
        let a = frame(512, 256, |_, _| [240, 240, 240]);
        let b = frame(512, 256, |x, y| if x < 160 && y < 160 { [20, 20, 20] } else { [240, 240, 240] });
        assert!(screen_changed(&a, &b));
    }

    #[test]
    fn different_sizes_count_as_changed() {
        assert!(screen_changed(&frame(10, 10, |_, _| [0, 0, 0]), &frame(20, 10, |_, _| [0, 0, 0])));
    }
}
