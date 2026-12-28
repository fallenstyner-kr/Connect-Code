//! 백그라운드 모드(plan_skydive P4-8)의 순수 규칙 — 대상 앱 하나를 고정하고, 포인터와 앞 창을 건드리지 않고 창에 직접
//! 보낼 메시지를 만든다. Win32 전송은 `windows/bg.rs`, UI Automation 실행은 `windows/uia.rs` 다.
use super::contract::{chord_keys, type_units, Action, Batch, Step};
use super::driver::{Frame, Point, Rect, TypeUnit, WindowRef};
use super::Stop;

/// 창 메시지 번호(`WM_*`).
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MOUSEWHEEL: u32 = 0x020A;

const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;

/// 창에 보낼 메시지 하나. 좌표는 화면 물리 픽셀이다(클라이언트 좌표 변환은 보내는 쪽).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgMsg {
    Mouse { msg: u32, at: Point, wparam: usize },
    Wheel { at: Point, delta: i32 },
    Key { msg: u32, vk: u16, extended: bool },
    Char { unit: u16 },
}

/// 연결할 수 있는 창 하나 — `start` 는 프로세스 생성 시각(PID 재사용을 거른다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub window: WindowRef,
    pub start: u64,
}

/// 연결된 대상 — 메모리에만 있다.
#[derive(Debug, Clone)]
pub struct Bound {
    pub window: WindowRef,
    pub start: u64,
    /// 마지막 스크린샷의 영역(대상 창들의 합). 좌표 0~1000 은 이 영역 기준이다. 찍기 전에는 없다.
    pub region: Option<Rect>,
}

/// 대상 앱에 열려 있는 메뉴·펼침 목록의 수.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenMenus {
    /// 따로 뜬 팝업 창 — 언제나 셀 수 있다.
    pub windows: usize,
    /// 앱 창 안에 그려진 것. 읽지 못했으면 `None`.
    pub inside: Option<usize>,
}

impl OpenMenus {
    /// `before` 보다 늘었는가. 알 수 없으면 `None`.
    pub fn opened_since(self, before: Self) -> Option<bool> {
        if self.windows > before.windows {
            return Some(true);
        }
        Some(self.windows + self.inside? > before.windows + before.inside?)
    }
}

/// UI Automation 으로 누른 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invoked {
    Done,
    /// 누를 수 있는 패턴이 없다 — 창 메시지로 보낸다.
    Unsupported,
    /// 불렀지만 결과를 모른다 — **다시 누르지 않는다**.
    Unknown,
    /// 앞 요청이 아직 끝나지 않아 **아무것도 보내지 않았다**.
    NotSent,
}

/// 사각형들을 모두 덮는 사각형.
pub fn union(rects: impl Iterator<Item = Rect>) -> Option<Rect> {
    rects.reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        let width = (a.x + a.width).max(b.x + b.width) - x;
        let height = (a.y + a.height).max(b.y + b.height) - y;
        Rect { x, y, width, height }
    })
}

/// `pixels`(사각형 `from` 크기의 BGRA)를 `frame`(원점이 `region`)에 덮어 그린다. 밖으로 나가는 부분은 버린다.
pub fn blit(frame: &mut Frame, region: Rect, pixels: &[u8], from: Rect) {
    if pixels.len() != from.width.max(0) as usize * from.height.max(0) as usize * 4 {
        return;
    }
    let x0 = from.x.max(region.x);
    let x1 = (from.x + from.width).min(region.x + frame.width as i32);
    if x1 <= x0 {
        return;
    }
    let row = (x1 - x0) as usize * 4;
    for y in from.y.max(region.y)..(from.y + from.height).min(region.y + frame.height as i32) {
        let source = ((y - from.y) as usize * from.width as usize + (x0 - from.x) as usize) * 4;
        let target = ((y - region.y) as usize * frame.width as usize + (x0 - region.x) as usize) * 4;
        frame.bgra[target..target + row].copy_from_slice(&pixels[source..source + row]);
    }
}

/// `frame`(원점이 `region`)에서 `patch` 부분만 잘라 BGRA 로 — 승인 카드 미리보기와 재확인에 쓴다.
pub fn crop(frame: &Frame, region: Rect, patch: Rect) -> Vec<u8> {
    let mut out = Frame { width: patch.width.max(0) as u32, height: patch.height.max(0) as u32, bgra: vec![0; patch.width.max(0) as usize * patch.height.max(0) as usize * 4] };
    blit(&mut out, patch, &frame.bgra, Rect { x: region.x, y: region.y, width: frame.width as i32, height: frame.height as i32 });
    out.bgra
}

/// 여러 앱을 한 창·한 프로세스에 담는 컨테이너는 연결하지 않는다 — 다른 탭·앱이 새고 엉뚱한 곳에 입력된다.
pub fn refused_exe(exe: &str) -> Option<&'static str> {
    let exe = exe.to_ascii_lowercase();
    match exe.as_str() {
        "windowsterminal.exe" => Some("Windows Terminal holds several programs in tabs. Start the shell in its own console window instead."),
        "applicationframehost.exe" => Some("This window belongs to the Store app frame host. Name the Store app itself."),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChooseError {
    NotFound,
    /// 이름이 여러 프로세스에 맞는다 — 고르지 않는다.
    Ambiguous(Vec<String>),
    Refused(&'static str),
}

fn stem(exe: &str) -> &str {
    exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(exe)
}

/// 앱 이름(실행 파일 이름, 없으면 창 제목의 일부)에 맞는 **한 프로세스**를 고른다.
pub fn choose(name: &str, candidates: &[Candidate]) -> Result<Candidate, ChooseError> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return Err(ChooseError::NotFound);
    }
    let wanted = stem(&name);
    let by_exe: Vec<&Candidate> = candidates.iter().filter(|c| stem(&c.window.exe).eq_ignore_ascii_case(wanted)).collect();
    let found = if by_exe.is_empty() {
        candidates.iter().filter(|c| c.window.title.to_lowercase().contains(&name)).collect()
    } else {
        by_exe
    };
    let Some(first) = found.first() else { return Err(ChooseError::NotFound) };
    if let Some(why) = refused_exe(&first.window.exe) {
        return Err(ChooseError::Refused(why));
    }
    if found.iter().any(|c| c.window.pid != first.window.pid) {
        let mut names: Vec<String> = found.iter().map(|c| super::review::visible_title(&c.window.title)).collect();
        names.truncate(6);
        return Err(ChooseError::Ambiguous(names));
    }
    Ok((*first).clone())
}

/// 백그라운드에서 할 수 없는 행동이 있으면 **아무것도 보내기 전에** 거절한다.
pub fn check(batch: &Batch) -> Result<(), Stop> {
    for step in &batch.steps {
        match step.action {
            Action::Click | Action::DoubleClick | Action::RightClick | Action::Scroll | Action::Type | Action::Wait => {}
            Action::Press => {
                let text = step.text.as_deref().unwrap_or_default();
                // 창 메시지로는 수식키 상태를 바꿀 수 없다 — `ctrl+s` 가 그냥 `s` 가 된다.
                if chord_keys(text).is_none_or(|keys| keys.len() != 1) {
                    return Err(Stop::ModifierNeedsDrive);
                }
            }
            Action::Open | Action::Move | Action::Label | Action::Box | Action::Line => return Err(Stop::NotInBackground),
        }
    }
    Ok(())
}

fn key(vk: u16, extended: bool) -> [BgMsg; 2] {
    [BgMsg::Key { msg: WM_KEYDOWN, vk, extended }, BgMsg::Key { msg: WM_KEYUP, vk, extended }]
}

/// 이 단계가 대상 칸에 글자를 넣는가 — 비밀번호 칸 거절의 대상이다. 글자 하나짜리 `press` 도 넣는 것이다(plan/47 D-04).
/// `enter`·`tab`·방향키·지우기는 아니다(입력해 둔 로그인 창을 제출할 수 있어야 한다).
pub fn enters_text(step: &Step) -> bool {
    match step.action {
        Action::Type => true,
        Action::Press => chord_keys(step.text.as_deref().unwrap_or_default())
            .and_then(|keys| keys.first().copied())
            // space · 숫자 · 영문 · `=` `,` `-` `.` `/` · `[` · `]`
            .is_some_and(|k| matches!(k.vk, 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0xBB..=0xBF | 0xDB | 0xDD)),
        _ => false,
    }
}

/// 한 단계를 메시지로. `at` 은 포인터 행동의 화면 좌표(없는 scroll 은 대상 가운데를 넘긴다).
pub fn messages(step: &Step, at: Point) -> Vec<BgMsg> {
    let mouse = |msg, wparam| BgMsg::Mouse { msg, at, wparam };
    match step.action {
        Action::Click => vec![mouse(WM_LBUTTONDOWN, 1), mouse(WM_LBUTTONUP, 0)],
        Action::DoubleClick => vec![mouse(WM_LBUTTONDOWN, 1), mouse(WM_LBUTTONUP, 0), mouse(WM_LBUTTONDBLCLK, 1), mouse(WM_LBUTTONUP, 0)],
        Action::RightClick => vec![mouse(WM_RBUTTONDOWN, 2), mouse(WM_RBUTTONUP, 0)],
        // `dy` 는 양수가 아래, `WM_MOUSEWHEEL` 은 양수가 위다.
        Action::Scroll => vec![BgMsg::Wheel { at, delta: super::runner::wheel_delta(step.dy.unwrap_or(0)) }],
        Action::Press => chord_keys(step.text.as_deref().unwrap_or_default())
            .and_then(|keys| keys.first().copied())
            .map_or_else(Vec::new, |k| key(k.vk, k.extended).to_vec()),
        Action::Type => type_units(step.text.as_deref().unwrap_or_default())
            .into_iter()
            .flat_map(|unit| match unit {
                TypeUnit::Units(units) => units.into_iter().map(|unit| BgMsg::Char { unit }).collect::<Vec<_>>(),
                TypeUnit::Enter => key(VK_RETURN, false).to_vec(),
                TypeUnit::Tab => key(VK_TAB, false).to_vec(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `MAKELPARAM` — 음수 좌표(왼쪽 모니터)도 16비트 두 칸에 담는다.
pub fn point_lparam(x: i32, y: i32) -> isize {
    (((y as u16 as u32) << 16) | (x as u16 as u32)) as i32 as isize
}

/// `WM_KEYDOWN`/`WM_KEYUP` 의 `lParam` — 반복 1, 스캔 코드, 확장 키, 뗄 때 30·31번 비트.
pub fn key_lparam(msg: u32, scan: u32, extended: bool) -> isize {
    let mut value: u32 = 1 | ((scan & 0xFF) << 16);
    if extended {
        value |= 1 << 24;
    }
    if msg == WM_KEYUP {
        value |= 0xC000_0000;
    }
    value as i32 as isize
}

/// 대상 앱의 답을 기다려야 하는 창 호출(`PrintWindow`)의 시간 제한.
pub const WINDOW_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// 제한 시간을 넘겨 아직 끝나지 않은 호출을 이만큼까지만 둔다 — 막힌 스레드가 끝없이 쌓이지 않게.
const MAX_STUCK_CALLS: usize = 4;
/// 지금 돌고 있는(또는 막혀 있는) 창 호출의 창 핸들.
static WINDOW_CALLS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

struct WindowCall(isize);

impl Drop for WindowCall {
    fn drop(&mut self) {
        let mut calls = WINDOW_CALLS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = calls.iter().position(|k| *k == self.0) {
            calls.swap_remove(at);
        }
    }
}

/// `job` 을 별도 스레드에서 돌리고 `timeout` 안에 끝나지 않으면 `None`.
/// Windows 는 창이 멈춘 지 몇 초가 지나야 "응답 없음"으로 치므로, 그 전에 부른 `PrintWindow` 는 앱이 풀릴 때까지
/// 돌아오지 않는다. 앞의 호출이 아직 막혀 있는 창은 다시 부르지 않고 바로 `None`.
pub fn bounded_window_call<T: Send + 'static>(
    window: isize,
    timeout: std::time::Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let call = {
        let mut calls = WINDOW_CALLS.lock().unwrap_or_else(|e| e.into_inner());
        if calls.len() >= MAX_STUCK_CALLS || calls.contains(&window) {
            return None;
        }
        calls.push(window);
        WindowCall(window)
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("desktop-window-call".into())
        .spawn(move || {
            let out = job();
            drop(call);
            let _ = tx.send(out);
        })
        .ok()?;
    rx.recv_timeout(timeout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::contract::parse;
    use serde_json::json;

    fn batch(steps: serde_json::Value) -> Batch {
        parse(&json!({ "steps": steps })).unwrap()
    }

    fn candidate(pid: u32, exe: &str, title: &str) -> Candidate {
        Candidate { window: WindowRef { hwnd: pid as isize, pid, exe: exe.into(), title: title.into() }, start: 1 }
    }

    #[test]
    fn one_process_is_chosen_and_containers_or_ties_are_refused() {
        let list = [
            candidate(1, "notepad.exe", "메모 - 메모장"),
            candidate(1, "notepad.exe", "두 번째 창"),
            candidate(2, "chrome.exe", "Report - Chrome"),
            candidate(3, "chrome.exe", "Mail - Chrome"),
            candidate(4, "WindowsTerminal.exe", "PowerShell"),
        ];
        assert_eq!(choose("Notepad.exe", &list).unwrap().window.pid, 1, "같은 프로세스의 창 여러 개는 하나다");
        assert_eq!(choose("report", &list).unwrap().window.pid, 2, "실행 파일 이름이 없으면 제목으로");
        assert!(matches!(choose("chrome", &list), Err(ChooseError::Ambiguous(n)) if n.len() == 2));
        assert!(matches!(choose("windowsterminal", &list), Err(ChooseError::Refused(_))));
        assert_eq!(choose("slack", &list), Err(ChooseError::NotFound));
        assert_eq!(choose("  ", &list), Err(ChooseError::NotFound));
    }

    #[test]
    fn modifier_chords_and_pointer_only_actions_are_refused_before_anything_is_sent() {
        assert_eq!(check(&batch(json!([{ "action": "press", "text": "ctrl+s", "effect": "none" }]))), Err(Stop::ModifierNeedsDrive));
        assert_eq!(check(&batch(json!([{ "action": "move", "x": 1, "y": 1, "effect": "none" }]))), Err(Stop::NotInBackground));
        assert_eq!(check(&batch(json!([{ "action": "open", "text": "notepad", "effect": "none" }]))), Err(Stop::NotInBackground));
        assert_eq!(check(&batch(json!([{ "action": "press", "text": "enter", "effect": "none" }]))), Ok(()));
    }

    #[test]
    fn steps_become_window_messages() {
        let at = Point { x: 5, y: 6 };
        let step = |s: serde_json::Value| batch(json!([s])).steps.remove(0);
        let click = messages(&step(json!({ "action": "click", "x": 1, "y": 1, "effect": "none" })), at);
        assert_eq!(click, vec![BgMsg::Mouse { msg: WM_LBUTTONDOWN, at, wparam: 1 }, BgMsg::Mouse { msg: WM_LBUTTONUP, at, wparam: 0 }]);
        let typed = messages(&step(json!({ "action": "type", "text": "a\n😀", "effect": "none" })), at);
        assert_eq!(typed.len(), 1 + 2 + 2, "글자 1 · Enter 누름/뗌 · 서로게이트 2: {typed:?}");
        assert_eq!(typed[0], BgMsg::Char { unit: 'a' as u16 });
        let scroll = messages(&step(json!({ "action": "scroll", "dy": 120, "effect": "none" })), at);
        assert!(matches!(scroll[..], [BgMsg::Wheel { delta, .. }] if delta < 0), "아래로 = 음수 휠: {scroll:?}");
    }

    #[test]
    fn only_target_pixels_land_on_the_black_canvas() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        assert_eq!(union([r(10, 10, 5, 5), r(20, 0, 5, 5)].into_iter()), Some(r(10, 0, 15, 15)));
        assert_eq!(union(std::iter::empty()), None);
        let mut canvas = Frame { width: 4, height: 2, bgra: vec![0; 32] };
        // 왼쪽 위가 영역 밖에 걸친 2×2 창 — 겹치는 한 픽셀만 들어온다.
        blit(&mut canvas, r(0, 0, 4, 2), &[7; 16], r(-1, -1, 2, 2));
        assert_eq!(canvas.bgra.iter().filter(|b| **b == 7).count(), 4);
        assert_eq!(crop(&canvas, r(0, 0, 4, 2), r(0, 0, 2, 1)), vec![7, 7, 7, 7, 0, 0, 0, 0]);
        blit(&mut canvas, r(0, 0, 4, 2), &[9; 3], r(0, 0, 2, 2));
        assert!(!canvas.bgra.contains(&9), "크기가 맞지 않는 픽셀은 버린다");
    }

    #[test]
    fn lparams_pack_like_win32() {
        assert_eq!(point_lparam(1, 2), 0x0002_0001);
        assert_eq!(point_lparam(-1, 0), 0x0000_FFFF);
        assert_eq!(key_lparam(WM_KEYDOWN, 0x1C, false), 0x001C_0001);
        assert_eq!(key_lparam(WM_KEYUP, 0x1C, true) as u32, 0xC11C_0001);
    }

    #[test]
    fn a_window_call_that_hangs_is_given_up_and_not_repeated_on_the_same_window() {
        use std::time::{Duration, Instant};
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let started = Instant::now();
        assert_eq!(bounded_window_call(-7001, Duration::from_millis(100), move || gate.recv().is_ok()), None);
        assert!(started.elapsed() < Duration::from_secs(2));
        // 막혀 있는 창은 바로 거절하고, 다른 창은 그대로 부른다.
        assert_eq!(bounded_window_call(-7001, Duration::from_secs(5), || 1), None);
        assert_eq!(bounded_window_call(-7002, Duration::from_secs(5), || 2), Some(2));
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while bounded_window_call(-7001, Duration::from_secs(1), || 3).is_none() {
            assert!(Instant::now() < until, "풀린 창은 다시 부를 수 있어야 한다");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
