//! 사용자 개입 감지 · 대상 고정 · 승인 뒤 재일치. 플랫폼과 무관하다 — `DesktopDriver` 트레이트만 안다.
//! opensky app/controls/input-guard.js · headless/target.js 의 규칙을 옮겼다(MIT).
use super::contract::{Action, Batch};
use super::driver::{Control, DesktopDriver, Display, FieldRef, FocusRef, Integrity, Point, Rect, WindowRef};
use super::geometry;
use super::interrupt::InterruptBus;
use super::Stop;
use std::collections::HashSet;
use std::sync::Arc;

/// 한/영(`VK_HANGUL`)·한자(`VK_HANJA`)·재생(`VK_MEDIA_PLAY_PAUSE`) 키는 눌린 채 남아 있는 경우가 있다 — 시작 때 눌려 있었다면 개입으로 세지 않는다(STOP-6).
/// 한글 자판의 한/영·한자 키는 뗌 신호를 보내지 않는 일이 있어, 빠진 키가 있으면 그 PC 에서는 모든 입력이 거절된다.
const LATCHED_KEYS: [u8; 3] = [0x15, 0x19, 0xB3];

/// 키보드만 쓰거나 기다리는 동안 봐주는 커서 흔들림(px). 클릭·휠은 커서 자리에서 일어나므로 봐주지 않는다.
pub const KEYBOARD_DRIFT_PX: i32 = 2;
/// 마우스 버튼 대기 상한 (ACT-5).
pub const MOUSE_WAIT_MS: u64 = 5_000;
/// 재일치 상한과 간격 (ASK-10).
pub const REMATCH_MS: u64 = 15_000;
pub const REMATCH_STEP_MS: u64 = 50;
/// 정확 일치가 이만큼 안 되면, 묶을 때 비활성이던 창에 한해 "활성화 시각 효과" 가능성을 본다.
pub const REFRESH_AFTER_MS: u64 = 400;
/// 새 기준 화면이 안정적인지 보는 두 번 캡처 사이 간격.
pub const REFRESH_STABLE_MS: u64 = 100;

/// 묶음 실행 동안 사람이 개입했는지 본다.
pub struct Watch {
    latched: HashSet<u8>,
    expected_cursor: Option<Point>,
    /// 저수준 훅의 판정(P4-4)과 시작할 때의 개입 횟수.
    interrupts: Option<(Arc<InterruptBus>, u64)>,
}

impl Watch {
    pub fn begin(driver: &dyn DesktopDriver) -> Self {
        let state = driver.input_state();
        let latched = state.keys.iter().copied().filter(|k| LATCHED_KEYS.contains(k)).collect();
        Watch { latched, expected_cursor: None, interrupts: None }
    }

    /// 훅 판정을 함께 본다 — 폴링이 놓치는 짧은 입력도 잡는다.
    pub fn attach(&mut self, bus: Arc<InterruptBus>) {
        let since = bus.takeovers();
        self.interrupts = Some((bus, since));
    }

    /// 엔진이 커서를 옮긴 뒤 기대 위치를 갱신한다.
    pub fn moved_to(&mut self, p: Point) {
        self.expected_cursor = Some(p);
    }

    /// 입력 직전마다 부른다. 개입이 보이면 `UserTookOver`.
    ///
    /// `GetAsyncKeyState` 폴링은 두 확인 사이의 아주 짧은 키 입력을 놓칠 수 있다 — `attach` 한 훅 판정이 그것을 잡는다.
    pub fn check(&mut self, driver: &dyn DesktopDriver) -> Result<(), Stop> {
        self.check_within(driver, 0)
    }

    /// `check` 와 같되 커서가 기대 위치에서 `drift` 픽셀까지 벗어난 것은 봐준다.
    pub fn check_within(&mut self, driver: &dyn DesktopDriver, drift: i32) -> Result<(), Stop> {
        if let Some(stop) = self.interrupts.as_ref().and_then(|(bus, since)| bus.stop_reason(*since)) {
            return Err(stop);
        }
        let state = driver.input_state();
        // 눌려 있다 뗀 걸린 키는 목록에서 뺀다 — 그 뒤 다시 누르면 개입이다.
        self.latched.retain(|k| state.keys.contains(k));
        // 수식키도 센다: 누른 채 두는 수식키는 우리 입력을 바꾼다.
        if state.keys.iter().any(|k| !self.latched.contains(k)) {
            return Err(Stop::UserTookOver);
        }
        if state.mouse_buttons != 0 {
            return Err(Stop::UserTookOver);
        }
        if let Some(expected) = self.expected_cursor {
            let moved = |now: Point| (now.x - expected.x).abs() > drift || (now.y - expected.y).abs() > drift;
            if moved(driver.cursor()?) {
                // 한 번 다시 읽는다 — 그래도 다르면 사람이 옮긴 것이다.
                driver.pause(10);
                if moved(driver.cursor()?) {
                    return Err(Stop::UserTookOver);
                }
            }
        }
        Ok(())
    }

    /// 마우스 버튼이 눌려 있으면 최대 5초 기다린다 (ACT-5). 그래도 눌려 있으면 `UserTookOver`.
    pub fn wait_mouse_released(&mut self, driver: &dyn DesktopDriver, cancel: &dyn Fn() -> bool) -> Result<(), Stop> {
        let start = driver.now_ms();
        loop {
            if driver.input_state().mouse_buttons == 0 {
                return Ok(());
            }
            if cancel() {
                return Err(Stop::Cancelled);
            }
            if driver.now_ms().saturating_sub(start) >= MOUSE_WAIT_MS {
                return Err(Stop::UserTookOver);
            }
            driver.pause(50);
        }
    }
}

/// 한 단계의 대상 — 점과 그 주변 패치.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundTarget {
    pub step: usize,
    pub point: Point,
    pub patch: Rect,
    pub pixels: Vec<u8>,
    pub window: Option<WindowRef>,
    /// 클릭·더블클릭 지점의 컨트롤(UI Automation, P3). 읽을 수 없으면 `None` — "모른다"이지 "안전하다"가 아니다.
    pub control: Option<Control>,
    /// 묶을 때 이 창이 앞 창이 아니었다. 호스트가 승인 뒤 창을 앞으로 되돌리면 제목 줄·캐럿 같은 활성화 시각 효과가
    /// 패치 안에서 바뀌므로, 이런 대상만 창·컨트롤 신원이 같을 때 새 기준 화면으로 갱신할 수 있다(`rematch`).
    /// 묶을 때 이미 앞 창이던 대상은 끝까지 픽셀 정확 일치만 통과한다.
    pub inactive: bool,
}

/// 승인 카드를 띄우기 전에 기록한 "이 묶음이 적용될 대상".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub display: Display,
    /// 이 기록이 시작하는 단계(0부터). 재승인(`NeedsApproval`) 뒤에는 그 단계다.
    pub from: usize,
    /// `from` 이후 첫 화면을 바꾸는 단계(click·double·right·open, 다시 승인받는 자리 있는 scroll). 그 뒤 단계의
    /// 대상은 재일치에서 뺀다.
    pub first_change: Option<usize>,
    /// 키 단계가 클릭보다 앞서는 묶음에서만 기록한다(그렇지 않으면 클릭 뒤 앞 창을 쓴다).
    pub foreground: Option<WindowRef>,
    pub focus: Option<FocusRef>,
    /// 키를 보낼 칸의 UIA 식별(P3) — `focus` 보다 촘촘하다. 읽을 수 없으면 `None`, 그 뒤에도 `None` 이어야 통과한다.
    pub field: Option<FieldRef>,
    pub targets: Vec<BoundTarget>,
    /// 위치 없는 scroll 이 쓸 커서 위치.
    pub cursor: Point,
}

fn changes_screen(action: Action) -> bool {
    matches!(action, Action::Click | Action::DoubleClick | Action::RightClick | Action::Open)
}

/// 묶음의 대상을 기록한다 (처음부터).
pub fn bind(batch: &Batch, driver: &dyn DesktopDriver) -> Result<Binding, Stop> {
    bind_from(batch, driver, 0)
}

/// `from` 단계부터의 대상을 기록한다 — `NeedsApproval` 뒤 새 승인을 받을 때 쓴다.
pub fn bind_from(batch: &Batch, driver: &dyn DesktopDriver, from: usize) -> Result<Binding, Stop> {
    let display = driver.display()?;
    let steps = &batch.steps;
    let first_change = (from..steps.len()).find(|&i| changes_screen(steps[i].action));
    let first_key = (from..steps.len()).find(|&i| matches!(steps[i].action, Action::Type | Action::Press));
    let keys_first = match (first_key, first_change) {
        (Some(key), Some(change)) => key < change,
        (Some(_), None) => true,
        _ => false,
    };
    // 자리를 정한 scroll 에서 다시 승인받는 기록(`from > 0`)은 그 휠이 화면을 옮긴다 — 뒤의 클릭까지 휠 전의 화면에
    // 고정하면 승인해도 `target-changed` 로만 끝난다. 고정은 그 휠까지이고, 뒤 단계는 새 화면을 다시 승인받는다.
    // 뒤에 화면을 바꾸는 단계가 없으면 더 물을 것이 없으니 그대로 둔다.
    let rescrolls = from > 0 && steps.get(from).is_some_and(|s| s.action == Action::Scroll && s.at.is_some());
    let first_change = first_change.map(|first| if rescrolls { from } else { first });
    let cursor = driver.cursor()?;

    let (mut foreground, mut focus, mut field) = (None, None, None);
    if keys_first {
        // 키를 보낼 창을 정할 수 없으면 시작하지 않는다. 앞 창이 자기 창이면 모델이 먼저 대상 창을 클릭해야 한다.
        let window = driver.foreground().ok_or(Stop::TargetChanged)?;
        check_window(driver, &window)?;
        focus = driver.focused_control(&window);
        field = super::runner::settled_field(driver, &window);
        foreground = Some(window);
    }

    let front = driver.foreground();
    let mut targets = Vec::new();
    // 앞 단계가 이미 포인터를 옮겼다면 위치 없는 scroll 은 그 자리에서 하므로 지금 커서를 대상으로 삼지 않는다.
    let mut pointer_moves = false;
    for (i, step) in steps.iter().enumerate().skip(from) {
        let positioned = matches!(step.action, Action::Click | Action::DoubleClick | Action::RightClick | Action::Scroll);
        let moved_before = pointer_moves;
        if step.at.is_some() && matches!(step.action, Action::Move | Action::Click | Action::DoubleClick | Action::RightClick | Action::Scroll) {
            pointer_moves = true;
        }
        if !positioned || (step.at.is_none() && moved_before) {
            continue;
        }
        let point = match step.at {
            Some((gx, gy)) => geometry::to_screen(&display.grid, gx, gy),
            // 위치 없는 scroll — 커서가 대상이다. 화면 밖이면 시작하지 않는다.
            None => {
                geometry::to_grid(&display.grid, cursor).ok_or(Stop::TargetChanged)?;
                cursor
            }
        };
        let window = driver.window_at(point);
        if let Some(w) = &window {
            check_window(driver, w)?;
        }
        let patch = geometry::patch_around(&display.grid, point);
        let pixels = driver.capture(Some(patch))?.bgra;
        // 이름은 클릭·더블클릭만 읽는다(오른쪽 클릭은 메뉴를 여는 동작이라 다음 단계에서 판정한다).
        let control = match (&window, step.action) {
            (Some(w), Action::Click | Action::DoubleClick) => driver.control_at(point, w),
            _ => None,
        };
        let inactive = match (&window, &front) {
            (Some(w), Some(f)) => w.hwnd != f.hwnd,
            (Some(_), None) => true,
            _ => false,
        };
        targets.push(BoundTarget { step: i, point, patch, pixels, window, control, inactive });
    }
    Ok(Binding { display, from, first_change, foreground, focus, field, targets, cursor })
}

/// 자기 창·관리자 창이면 거부한다 (D-4, ACT-8).
pub fn check_window(driver: &dyn DesktopDriver, window: &WindowRef) -> Result<(), Stop> {
    if driver.is_own_window(window) {
        return Err(Stop::OwnWindow);
    }
    if driver.integrity(window) == Integrity::Higher {
        return Err(Stop::ElevatedWindow);
    }
    Ok(())
}

/// 승인 뒤, 기록과 지금 화면이 다시 같아질 때까지 기다린다 (ASK-10). 최대 15초, 50ms 간격.
/// `upto_step` 까지의 대상만 본다 — 그 뒤 단계는 앞 단계가 화면을 바꾸므로 실행 중에 확인한다.
///
/// 돌려주는 `Binding` 은 이후 실행이 쓸 기록이다. 보통은 받은 것과 같고, 묶을 때 비활성이던 창이 앞으로 나오며
/// 패치가 달라진 경우에만 그 대상의 기준 화면이 지금 화면으로 바뀐다(`try_refresh`).
pub fn rematch(binding: &Binding, upto_step: usize, driver: &dyn DesktopDriver, cancel: &dyn Fn() -> bool) -> Result<Binding, Stop> {
    let start = driver.now_ms();
    loop {
        if cancel() {
            return Err(Stop::Cancelled);
        }
        if driver.display()? != binding.display {
            return Err(Stop::DisplayChanged);
        }
        if matches_now(binding, upto_step, driver)? {
            return Ok(binding.clone());
        }
        let elapsed = driver.now_ms().saturating_sub(start);
        if elapsed >= REFRESH_AFTER_MS {
            if let Some(fresh) = try_refresh(binding, upto_step, driver)? {
                return Ok(fresh);
            }
        }
        if elapsed >= REMATCH_MS {
            return Err(Stop::TargetChanged);
        }
        driver.pause(REMATCH_STEP_MS);
    }
}

fn foreground_ok(binding: &Binding, driver: &dyn DesktopDriver) -> bool {
    let Some(expected) = &binding.foreground else { return true };
    let Some(now) = driver.foreground() else { return false };
    now.hwnd == expected.hwnd && driver.focused_control(&now) == binding.focus
}

fn matches_now(binding: &Binding, upto_step: usize, driver: &dyn DesktopDriver) -> Result<bool, Stop> {
    if !foreground_ok(binding, driver) {
        return Ok(false);
    }
    for target in binding.targets.iter().filter(|t| t.step <= upto_step) {
        if driver.capture(Some(target.patch))?.bgra != target.pixels {
            return Ok(false);
        }
    }
    Ok(true)
}

fn same_window(a: &WindowRef, b: &WindowRef) -> bool {
    a.hwnd == b.hwnd && a.pid == b.pid && a.exe == b.exe
}

/// 묶을 때 비활성이던 창이 이제 앞에 나와 있고, 그 지점의 창·컨트롤이 기록과 같으며, 화면이 안정적이면
/// 그 대상의 기준 화면을 지금 것으로 바꾼 기록을 돌려준다. 하나라도 이 조건을 못 채우면 `None` — 계속 기다린다.
///
/// 감수하는 점: 이 대상은 승인 카드를 본 시점과 지금 사이의 픽셀 변화를 잡지 못한다. 그 사이의 보호는
/// 창·컨트롤 신원 일치(+실행 직전 새 기준과의 비교)다. 묶을 때 이미 앞 창이던 대상에는 적용하지 않는다.
fn try_refresh(binding: &Binding, upto_step: usize, driver: &dyn DesktopDriver) -> Result<Option<Binding>, Stop> {
    if !foreground_ok(binding, driver) {
        return Ok(None);
    }
    let front = driver.foreground();
    let mut fresh = binding.clone();
    let mut changed = false;
    for target in fresh.targets.iter_mut().filter(|t| t.step <= upto_step) {
        if driver.capture(Some(target.patch))?.bgra == target.pixels {
            continue;
        }
        let (Some(window), Some(front)) = (target.window.clone(), front.as_ref()) else { return Ok(None) };
        if !target.inactive || window.hwnd != front.hwnd {
            return Ok(None);
        }
        match driver.window_at(target.point) {
            Some(now) if same_window(&now, &window) => {}
            _ => return Ok(None),
        }
        if let Some(bound) = &target.control {
            if driver.control_at(target.point, &window).as_ref() != Some(bound) {
                return Ok(None);
            }
        }
        let first = driver.capture(Some(target.patch))?.bgra;
        driver.pause(REFRESH_STABLE_MS);
        let second = driver.capture(Some(target.patch))?.bgra;
        if first != second {
            return Ok(None);
        }
        target.pixels = second;
        target.inactive = false;
        changed = true;
    }
    Ok(changed.then_some(fresh))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::contract::{Declared, Step};
    use crate::desktop::driver::fake::{FakeDriver, FakeScript};

    fn script(extra: &str) -> FakeScript {
        let base = r#""display":{"primary":[0,0,1000,1000]}"#;
        serde_json::from_str(&format!("{{{base}{}}}", if extra.is_empty() { String::new() } else { format!(",{extra}") })).unwrap()
    }

    fn windows() -> &'static str {
        r#""windows":[
            {"hwnd":1,"pid":10,"exe":"connect-desktop.exe","own":true,"rect":[0,0,500,1000]},
            {"hwnd":2,"pid":20,"exe":"notepad.exe","rect":[500,0,500,500]},
            {"hwnd":3,"pid":30,"exe":"admin.exe","integrity":"higher","rect":[500,500,500,500]}
        ],"foreground":[{"at":0,"value":2}],"focus":[{"at":0,"value":22}]"#
    }

    fn step(action: Action, at: Option<(f64, f64)>, text: Option<&str>) -> Step {
        Step { action, at, text: text.map(str::to_string), dy: None, seconds: None, size: None, declared: Declared::None }
    }

    fn batch(steps: Vec<Step>) -> Batch {
        Batch { steps }
    }

    #[test]
    fn latched_hangul_key_is_not_takeover() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"key","vk":21}]"#));
        let mut watch = Watch::begin(&d);
        assert!(watch.check(&d).is_ok());
    }

    #[test]
    fn pressing_hangul_again_is_takeover() {
        // 시작 때 눌림(0~100ms) → 뗌 → 200ms 에 다시 누름
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"key","vk":21,"hold_ms":100},{"at_ms":200,"kind":"key","vk":21}]"#));
        let mut watch = Watch::begin(&d);
        assert!(watch.check(&d).is_ok());
        d.pause(150);
        assert!(watch.check(&d).is_ok(), "뗀 상태 — 걸린 키 목록에서 빠진다");
        d.pause(100);
        assert_eq!(watch.check(&d), Err(Stop::UserTookOver));
    }

    #[test]
    fn latched_hanja_key_is_not_takeover_but_a_new_press_is() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"key","vk":25,"hold_ms":100},{"at_ms":200,"kind":"key","vk":25}]"#));
        let mut watch = Watch::begin(&d);
        assert!(watch.check(&d).is_ok(), "시작 때 걸려 있던 한자 키");
        d.pause(150);
        assert!(watch.check(&d).is_ok());
        d.pause(100);
        assert_eq!(watch.check(&d), Err(Stop::UserTookOver), "뗀 뒤 다시 누르면 개입");
    }

    #[test]
    fn shift_held_is_takeover() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"key","vk":16}]"#));
        assert_eq!(Watch::begin(&d).check(&d), Err(Stop::UserTookOver));
    }

    #[test]
    fn cursor_moved_one_pixel_is_takeover() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":50,"kind":"cursor","to":[101,100]}]"#));
        let mut watch = Watch::begin(&d);
        d.move_to(Point { x: 100, y: 100 }).unwrap();
        watch.moved_to(Point { x: 100, y: 100 });
        assert!(watch.check(&d).is_ok());
        d.pause(60);
        assert_eq!(watch.check(&d), Err(Stop::UserTookOver));
    }

    #[test]
    fn mouse_button_released_within_five_seconds_continues() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"button","mask":1,"hold_ms":1000}]"#));
        let mut watch = Watch::begin(&d);
        assert!(watch.wait_mouse_released(&d, &|| false).is_ok());
        assert!(d.now_ms() >= 1000 && d.now_ms() < 5000);
    }

    #[test]
    fn mouse_button_held_past_five_seconds_stops() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"button","mask":1}]"#));
        let mut watch = Watch::begin(&d);
        assert_eq!(watch.wait_mouse_released(&d, &|| false), Err(Stop::UserTookOver));
        assert!(d.now_ms() >= 5000);
    }

    #[test]
    fn mouse_wait_stops_on_cancel() {
        let d = FakeDriver::new(script(r#""user":[{"at_ms":0,"kind":"button","mask":1}]"#));
        let mut watch = Watch::begin(&d);
        assert_eq!(watch.wait_mouse_released(&d, &|| true), Err(Stop::Cancelled));
    }

    #[test]
    fn bind_rejects_typing_into_own_window_first() {
        let d = FakeDriver::new(script(&windows().replace(r#""foreground":[{"at":0,"value":2}]"#, r#""foreground":[{"at":0,"value":1}]"#)));
        let b = batch(vec![step(Action::Type, None, Some("hi"))]);
        assert_eq!(bind(&b, &d), Err(Stop::OwnWindow));
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn bind_without_a_foreground_window_refuses_keys() {
        let d = FakeDriver::new(script(&windows().replace(r#""foreground":[{"at":0,"value":2}]"#, r#""foreground":[]"#)));
        let b = batch(vec![step(Action::Press, None, Some("tab"))]);
        assert_eq!(bind(&b, &d), Err(Stop::TargetChanged));
    }

    #[test]
    fn bind_defers_keys_after_first_click() {
        // 앞 창이 자기 창이어도 첫 단계가 클릭이면 키 대상은 클릭 뒤로 미룬다.
        let d = FakeDriver::new(script(&windows().replace(r#""foreground":[{"at":0,"value":2}]"#, r#""foreground":[{"at":0,"value":1}]"#)));
        let b = batch(vec![step(Action::Click, Some((600.0, 100.0)), None), step(Action::Type, None, Some("hi"))]);
        let binding = bind(&b, &d).unwrap();
        assert!(binding.foreground.is_none() && binding.focus.is_none());
        assert_eq!(binding.first_change, Some(0));
        assert_eq!(binding.targets.len(), 1);
        assert_eq!(binding.targets[0].window.as_ref().unwrap().exe, "notepad.exe");
    }

    #[test]
    fn bind_records_foreground_and_focus_when_keys_come_first() {
        let d = FakeDriver::new(script(windows()));
        let b = batch(vec![step(Action::Type, None, Some("hi")), step(Action::Click, Some((600.0, 100.0)), None)]);
        let binding = bind(&b, &d).unwrap();
        assert_eq!(binding.foreground.as_ref().unwrap().hwnd, 2);
        assert_eq!(binding.focus, Some(FocusRef { hwnd: 22 }));
        assert_eq!(binding.first_change, Some(1));
    }

    #[test]
    fn bind_rejects_elevated_click_target() {
        let d = FakeDriver::new(script(windows()));
        let b = batch(vec![step(Action::Click, Some((600.0, 800.0)), None)]);
        assert_eq!(bind(&b, &d), Err(Stop::ElevatedWindow));
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn bind_rejects_own_window_click_target() {
        let d = FakeDriver::new(script(windows()));
        let b = batch(vec![step(Action::Click, Some((100.0, 100.0)), None)]);
        assert_eq!(bind(&b, &d), Err(Stop::OwnWindow));
    }

    #[test]
    fn bind_positionless_scroll_uses_the_cursor_and_refuses_the_own_window() {
        let d = FakeDriver::new(script(&format!(r#""cursor":[600,100],{}"#, windows())));
        let b = batch(vec![step(Action::Scroll, None, None)]);
        let binding = bind(&b, &d).unwrap();
        assert_eq!(binding.targets[0].point, Point { x: 600, y: 100 });
        let own = FakeDriver::new(script(&format!(r#""cursor":[100,100],{}"#, windows())));
        assert_eq!(bind(&b, &own), Err(Stop::OwnWindow));
        let outside = FakeDriver::new(script(r#""cursor":[5000,5000]"#));
        assert_eq!(bind(&b, &outside), Err(Stop::TargetChanged));
    }

    #[test]
    fn rematch_waits_until_patch_matches() {
        // bind 가 A 를 찍고, 재일치가 B,B,B 를 보다가 A 를 본다.
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]},{"color":[9,9,9]},{"color":[9,9,9]},{"color":[1,1,1]}]"#));
        let b = batch(vec![step(Action::Click, Some((500.0, 500.0)), None)]);
        let binding = bind(&b, &d).unwrap();
        let start = d.now_ms();
        assert!(rematch(&binding, 0, &d, &|| false).is_ok());
        assert!(d.now_ms() - start >= 150, "{}", d.now_ms() - start);
    }

    #[test]
    fn rematch_times_out_after_fifteen_seconds() {
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let b = batch(vec![step(Action::Click, Some((500.0, 500.0)), None)]);
        let binding = bind(&b, &d).unwrap();
        assert_eq!(rematch(&binding, 0, &d, &|| false), Err(Stop::TargetChanged));
        assert!(d.now_ms() >= 15_000);
    }

    #[test]
    fn rematch_fails_when_foreground_changed() {
        let d = FakeDriver::new(script(&windows().replace(r#""foreground":[{"at":0,"value":2}]"#, r#""foreground":[{"at":0,"value":2},{"at":10,"value":1}]"#)));
        let b = batch(vec![step(Action::Type, None, Some("x"))]);
        let binding = bind(&b, &d).unwrap();
        d.pause(20);
        assert_eq!(rematch(&binding, 0, &d, &|| false), Err(Stop::TargetChanged));
    }

    #[test]
    fn rematch_stops_on_cancel_and_on_display_change() {
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let b = batch(vec![step(Action::Click, Some((500.0, 500.0)), None)]);
        let binding = bind(&b, &d).unwrap();
        assert_eq!(rematch(&binding, 0, &d, &|| true), Err(Stop::Cancelled));
        let d2 = FakeDriver::new(script(r#""display_after":[{"at_ms":0,"primary":[0,0,800,600]}]"#));
        let moved = Binding { display: FakeDriver::new(script("")).display().unwrap(), ..binding.clone() };
        assert_eq!(rematch(&moved, 0, &d2, &|| false), Err(Stop::DisplayChanged));
    }

    #[test]
    fn rematch_ignores_targets_after_the_first_change() {
        // 두 번째 클릭의 패치는 첫 클릭 뒤에야 의미가 있다 — 재일치 대상이 아니다.
        // 프레임: 0번째 대상 = A, 1번째 대상 = B, 재일치가 보는 것 = A (이후 반복도 A).
        let d = FakeDriver::new(script(r#""frames":[{"color":[1,1,1]},{"color":[2,2,2]},{"color":[1,1,1]}]"#));
        let b = batch(vec![step(Action::Click, Some((100.0, 100.0)), None), step(Action::Click, Some((900.0, 900.0)), None)]);
        let binding = bind(&b, &d).unwrap();
        assert_eq!((binding.targets.len(), binding.first_change), (2, Some(0)));
        assert!(rematch(&binding, binding.first_change.unwrap(), &d, &|| false).is_ok());
        assert!(d.now_ms() < 100, "첫 확인에서 일치해야 한다: {}", d.now_ms());
    }

    fn inactive_script(foreground: &str, frames: &str) -> FakeScript {
        script(&format!(
            r#""windows":[
                {{"hwnd":1,"pid":10,"exe":"connect-desktop.exe","own":true,"rect":[0,0,500,1000]}},
                {{"hwnd":2,"pid":20,"exe":"notepad.exe","rect":[500,0,500,500]}}
            ],"foreground":{foreground},"focus":[{{"at":0,"value":22}}],"frames":{frames}"#
        ))
    }

    fn click_in_notepad() -> Batch {
        batch(vec![step(Action::Click, Some((750.0, 250.0)), None)])
    }

    #[test]
    fn a_target_bound_while_inactive_takes_the_activation_look_as_its_new_baseline() {
        // 묶을 때 앞 창은 호스트(1). 승인 뒤 메모장(2)이 앞으로 나오며 패치가 달라졌고 그대로 안정적이다.
        let d = FakeDriver::new(inactive_script(r#"[{"at":0,"value":1},{"at":30,"value":2}]"#, r#"[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let binding = bind(&click_in_notepad(), &d).unwrap();
        assert!(binding.targets[0].inactive);
        let fresh = rematch(&binding, 0, &d, &|| false).expect("새 기준으로 통과");
        assert!(!fresh.targets[0].inactive);
        assert_ne!(fresh.targets[0].pixels, binding.targets[0].pixels);
        assert_eq!(fresh.targets[0].window, binding.targets[0].window);
        assert!(d.now_ms() >= REFRESH_AFTER_MS, "정확 일치를 먼저 기다린다: {}", d.now_ms());
    }

    #[test]
    fn a_target_bound_while_active_is_never_refreshed() {
        let d = FakeDriver::new(inactive_script(r#"[{"at":0,"value":2}]"#, r#"[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let binding = bind(&click_in_notepad(), &d).unwrap();
        assert!(!binding.targets[0].inactive);
        assert_eq!(rematch(&binding, 0, &d, &|| false), Err(Stop::TargetChanged));
        assert!(d.now_ms() >= REMATCH_MS);
    }

    #[test]
    fn an_inactive_target_is_not_refreshed_while_another_window_is_in_front() {
        // 호스트가 포커스를 되돌리지 못했다 — 메모장이 앞이 아니면 화면이 달라도 받아들이지 않는다.
        let d = FakeDriver::new(inactive_script(r#"[{"at":0,"value":1}]"#, r#"[{"color":[1,1,1]},{"color":[9,9,9]}]"#));
        let binding = bind(&click_in_notepad(), &d).unwrap();
        assert_eq!(rematch(&binding, 0, &d, &|| false), Err(Stop::TargetChanged));
    }

    #[test]
    fn an_inactive_target_whose_pixels_keep_changing_is_not_refreshed() {
        // 계속 깜박이는 화면(안정 확인 두 캡처가 다르다)은 새 기준이 될 수 없다.
        let mut frames = vec![r#"{"color":[1,1,1]}"#.to_string()];
        for i in 0..900 {
            frames.push(if i % 2 == 0 { r#"{"color":[9,9,9]}"# } else { r#"{"color":[7,7,7]}"# }.to_string());
        }
        let d = FakeDriver::new(inactive_script(r#"[{"at":0,"value":1},{"at":30,"value":2}]"#, &format!("[{}]", frames.join(","))));
        let binding = bind(&click_in_notepad(), &d).unwrap();
        assert_eq!(rematch(&binding, 0, &d, &|| false), Err(Stop::TargetChanged));
    }
}
