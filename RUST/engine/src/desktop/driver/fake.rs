//! 시험용 드라이버 — 대본(JSON)대로 화면·창·사용자를 흉내 내고, 받은 호출을 기록한다.
//! 디버그 빌드와 시험에서만 컴파일된다(`driver::current` 참고). **실제 입력을 보내지 않는다.**
//!
//! 시각은 `pause` 로만 진행한다 — 실행기의 대기(5초 버튼 대기, 15초 재일치, 400ms 앞 창 유예)를 실제로 기다리지 않고 시험한다.
use super::{
    Button, Control, DesktopDriver, DesktopError, Display, FieldRead, FieldRef, FocusRef, Frame, GridSel, InputState, Integrity, Key, MonitorInfo,
    OpenResult, Point, Rect, Role, TypeUnit, WindowRef,
};
use crate::desktop::interrupt::{Input, InterruptBus, VK_ESCAPE};
use crate::desktop::monitors::{self, RawMonitor};
use crate::desktop::contract::KnownApp;
use crate::desktop::background::{BgMsg, Candidate, Invoked, OpenMenus};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Deserialize)]
pub struct FakeDisplay {
    /// [x, y, w, h]
    pub primary: [i32; 4],
    /// [x, y, w, h] — 없으면 primary 와 같다.
    #[serde(default, rename = "virtual")]
    pub virtual_desk: Option<[i32; 4]>,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// 모니터 여러 대(P4-5). 비어 있으면 `primary` 하나다 — 기존 대본은 그대로 동작한다.
    #[serde(default)]
    pub monitors: Vec<FakeMonitor>,
}

/// 가짜 모니터 하나.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeMonitor {
    /// [x, y, w, h]
    pub rect: [i32; 4],
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub dpi: Option<u32>,
    /// 이 모니터를 찍으면 이 색으로 채운다(없으면 `frames` 의 색) — 어느 모니터를 찍었는지 시험이 알아볼 수 있다.
    #[serde(default)]
    pub color: Option<[u8; 3]>,
}

fn default_start() -> u64 {
    1
}

fn default_dpi() -> u32 {
    96
}

/// `at_ms` 부터 쓰는 프레임 색.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeTimedFrame {
    pub at_ms: u64,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, Deserialize)]
pub struct FakeFrame {
    /// [r, g, b] — 한 가지 색으로 채운다.
    pub color: [u8; 3],
}

fn default_integrity() -> String {
    "same".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct FakeWindow {
    pub hwnd: isize,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub exe: String,
    #[serde(default)]
    pub title: String,
    /// "same" | "higher" | "unknown"
    #[serde(default = "default_integrity")]
    pub integrity: String,
    /// Connect Code 자신의 창인가.
    #[serde(default)]
    pub own: bool,
    /// 프로세스 생성 시각(P4-8) — 바꾸면 PID 가 재사용된 것처럼 보인다.
    #[serde(default = "default_start")]
    pub start: u64,
    /// 최소화된 창 — 프로세스는 살아 있지만 화면에는 없다.
    #[serde(default)]
    pub minimized: bool,
    /// 비밀번호 칸이 있는 창인가.
    #[serde(default)]
    pub password: bool,
    /// 키 메시지(Tab·Enter)를 받은 뒤 포커스가 비밀번호 칸으로 옮겨 간다(SCR-01).
    #[serde(default)]
    pub password_after_key: bool,
    /// [x, y, w, h] — `window_at` 이 이 사각형으로 찾는다.
    #[serde(default)]
    pub rect: [i32; 4],
}

/// 시각 `at`(ms) 부터 값이 `value` 다. 시각이 지난 마지막 항목이 현재 값. 0 은 "없음".
#[derive(Debug, Clone, Deserialize)]
pub struct FakeTimed {
    pub at: u64,
    pub value: isize,
}

/// 사람이 끼어드는 것을 흉내 낸다.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeUserEvent {
    pub at_ms: u64,
    /// "key" | "button" | "cursor"
    pub kind: String,
    #[serde(default)]
    pub vk: Option<u8>,
    /// button: 비트 마스크 (1 = 왼쪽)
    #[serde(default)]
    pub mask: Option<u8>,
    /// cursor: 사용자가 옮긴 위치
    #[serde(default)]
    pub to: Option<[i32; 2]>,
    /// 눌려 있는 시간. 없으면 계속.
    #[serde(default)]
    pub hold_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FakeOpenBrings {
    pub exe: String,
    pub after_ms: u64,
}

/// 시각 `at_ms` 부터 주 모니터가 바뀐다 (해상도 변경 흉내).
/// UI Automation 이 읽어 줄 컨트롤 하나 (P3). `rect` 안의 점이 이 컨트롤이다.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeControl {
    pub id: String,
    /// [x, y, w, h] 물리 화면 픽셀.
    pub rect: [i32; 4],
    /// "button" | "switch" | "link" | "checkbox" | "tab" | "radio" | "menu"
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub state: Option<bool>,
    /// 한 번 클릭하면 상태가 뒤집힌다(없으면 클릭해도 그대로 — "안 바뀜" 시험).
    #[serde(default)]
    pub flips_on_click: bool,
    /// 클릭하면 컨트롤이 화면에서 사라진다(메뉴가 닫힘).
    #[serde(default)]
    pub gone_after_click: bool,
    /// 상태 확인(`control_state`)이 처음 이 횟수만큼 "제때 읽지 못함"으로 실패한다(느린 앱). 큰 값 = 끝까지.
    #[serde(default)]
    pub unreadable_polls: u32,
}

/// 시각 `at` 부터 키보드 포커스가 있는 칸의 id. 빈 글 = 칸을 읽을 수 없음.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeField {
    pub at: u64,
    /// 빈 문자열은 "칸 없음", "?" 는 "제때 못 읽음".
    pub id: String,
    /// `[x, y, width, height]` — 없으면 크기 0.
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FakeDisplayChange {
    pub at_ms: u64,
    pub primary: [i32; 4],
}

#[derive(Debug, Clone, Deserialize)]
pub struct FakeScript {
    pub display: FakeDisplay,
    /// 캡처할 때마다 하나씩 소비하고, 다 쓰면 마지막을 반복한다. 비어 있으면 회색.
    #[serde(default)]
    pub frames: Vec<FakeFrame>,
    #[serde(default)]
    pub cursor: [i32; 2],
    /// 있으면 capture 가 `CaptureUnavailable(<이 글>)` 로 실패한다.
    #[serde(default)]
    pub capture_error: Option<String>,
    /// 첫 입력을 보낸 **뒤부터** capture 가 이 글로 실패한다 — 실행 뒤 새 스크린샷을 못 만드는 경우.
    #[serde(default)]
    pub capture_error_after_input: Option<String>,
    #[serde(default)]
    pub windows: Vec<FakeWindow>,
    /// UI Automation 실행이 대상 창을 앞으로 가져오는가(P4-8).
    #[serde(default)]
    pub invoke_takes_focus: bool,
    /// 이 이름(`role`)의 컨트롤을 누르면 메뉴가 열리고, 다른 컨트롤을 누르면 닫힌다(P4-8).
    #[serde(default)]
    pub invoke_opens_menu: bool,
    /// UI Automation 스레드가 앞 요청으로 바빠 누르기를 보내지 못한다(plan/45 F-08).
    #[serde(default)]
    pub invoke_busy: bool,
    /// 앱이 느려 누르기 요청이 중지할 때까지 처리되지 않는다.
    #[serde(default)]
    pub invoke_waits: bool,
    /// 열린 메뉴의 수를 읽지 못한다.
    #[serde(default)]
    pub popups_unknown: bool,
    #[serde(default)]
    pub foreground: Vec<FakeTimed>,
    #[serde(default)]
    pub focus: Vec<FakeTimed>,
    #[serde(default)]
    pub user: Vec<FakeUserEvent>,
    /// 첫 입력 뒤부터 capture 가 쓰는 프레임 (화면 변화 판정용).
    #[serde(default)]
    pub frames_after_input: Option<Vec<FakeFrame>>,
    /// 백그라운드 캡처(`bg_capture`)의 화면이 시각에 따라 저절로 바뀐다 — 기다리는 동안의 변화.
    #[serde(default)]
    pub bg_frames_at: Vec<FakeTimedFrame>,
    /// `open` 뒤 앞에 올 프로그램.
    #[serde(default)]
    pub open_brings: Option<FakeOpenBrings>,
    /// `open` 이 돌려줄 기대 실행 파일들.
    #[serde(default)]
    pub open_expect: Vec<String>,
    /// SendInput 실패 흉내 (UIPI) — 클릭·휠·글자가 `Os` 오류를 돌려준다.
    #[serde(default)]
    pub fail_send: bool,
    /// 캡처에 그대로 찍히는 자기 창들 — [x, y, w, h].
    #[serde(default)]
    pub own_rects: Vec<[i32; 4]>,
    /// 클릭만 실패 (이동은 통과) — "클릭은 한 번만 시도된다" 시험용.
    #[serde(default)]
    pub fail_click: bool,
    #[serde(default)]
    pub display_after: Vec<FakeDisplayChange>,
    /// n번째(0부터) `key_down` 에서 실패.
    #[serde(default)]
    pub fail_key_down_at: Option<usize>,
    /// 이 시각(ms)부터 화면을 읽을 수 없다.
    #[serde(default)]
    pub capture_fails_from: Option<u64>,
    /// 처음 n번의 `key_up` 이 실패한다.
    #[serde(default)]
    pub fail_key_ups: usize,
    /// UI Automation 이 읽을 수 있는 컨트롤들(P3). 없으면 어디서나 "읽을 수 없음".
    #[serde(default)]
    pub controls: Vec<FakeControl>,
    #[serde(default)]
    pub fields: Vec<FakeField>,
    /// `focused_field` 한 번이 걸리는 가짜 시간(ms) — 느린 UI Automation 을 흉내 낸다.
    #[serde(default)]
    pub field_cost_ms: u64,
    /// 저수준 훅이 보는 사용자 입력(P4-4). `input_state` 폴링에는 나타나지 않는다 — 폴링 사이의 짧은 입력을 흉내 낸다.
    #[serde(default)]
    pub hook: Vec<FakeHookEvent>,
    /// 입력 감시를 시작할 수 없다(훅 설치 실패).
    #[serde(default)]
    pub hook_install_fails: bool,
}

/// 가짜 시각 `at_ms` 가 지나면 `InterruptBus` 에 한 번 넣는다.
#[derive(Debug, Clone, Deserialize)]
pub struct FakeHookEvent {
    pub at_ms: u64,
    /// "esc"(눌렀다 뗌) | "key" | "button" | "lost"(훅 사망)
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FakeCall {
    Display,
    Capture { region: Option<[i32; 4]> },
    Cursor,
    Move { to: Point },
    Click { button: Button, count: u8 },
    Wheel { delta: i32 },
    KeyDown { key: Key },
    KeyUp { key: Key },
    Type { unit: TypeUnit },
    Open { app: KnownApp },
    Activate { hwnd: isize },
    /// 백그라운드: UI Automation 누르기 · 창 메시지.
    Invoke { id: String },
    Post { hwnd: isize, message: String },
}

impl FakeCall {
    /// 실제 입력을 보내는 호출인가 — "입력 0" 단언의 기준.
    fn is_input(&self) -> bool {
        !matches!(self, FakeCall::Display | FakeCall::Capture { .. } | FakeCall::Cursor | FakeCall::Activate { .. })
    }
}

#[derive(Default)]
struct State {
    next_frame: usize,
    next_after_frame: usize,
    input_seen: bool,
    now: u64,
    cursor: Option<Point>,
    key_downs: usize,
    key_ups: usize,
    /// `focused_field` 호출 수.
    field_reads: usize,
    /// open 뒤 앞 창이 바뀌는 시각과 창.
    foreground_override: Option<(u64, isize)>,
    /// 지금 메뉴가 열려 있는가(`invoke_opens_menu`).
    menu_open: bool,
    /// 클릭으로 상태가 뒤집힌 컨트롤 id.
    flipped: Vec<String>,
    /// 클릭으로 사라진 컨트롤 id.
    gone: Vec<String>,
    /// `control_state` 호출 수.
    state_polls: u32,
    /// 이미 넣은 훅 이벤트 수(대본 순서대로).
    hooks_delivered: usize,
    interrupts: Option<std::sync::Arc<InterruptBus>>,
}

pub struct FakeDriver {
    script: FakeScript,
    state: Mutex<State>,
    calls: Mutex<Vec<FakeCall>>,
    log_path: Option<PathBuf>,
    /// 격자 모니터 선택(P4-5).
    grid: Option<GridSel>,
}

impl FakeDriver {
    /// 단위 시험용 — 호출 기록 파일이 없다.
    pub fn new(script: FakeScript) -> Self {
        FakeDriver { script, state: Mutex::new(State::default()), calls: Mutex::new(Vec::new()), log_path: None, grid: None }
    }

    /// 격자 모니터를 정한다 — `driver::current_with` 가 쓴다.
    pub fn with_grid(mut self, grid: Option<GridSel>) -> Self {
        self.grid = grid;
        self
    }

    /// 지금 시각의 모니터 목록 — `display_after` 가 일어났으면 그 주 모니터 하나로 바뀐다(모니터가 빠진 것을 흉내).
    fn monitor_list(&self) -> Vec<MonitorInfo> {
        let d = &self.script.display;
        let now = self.st().now;
        let changed = self.script.display_after.iter().filter(|c| c.at_ms <= now).max_by_key(|c| c.at_ms);
        let raw: Vec<RawMonitor> = if let Some(c) = changed {
            vec![RawMonitor { rect: rect_of(c.primary), primary: true, dpi: d.dpi }]
        } else if d.monitors.is_empty() {
            vec![RawMonitor { rect: rect_of(d.primary), primary: true, dpi: d.dpi }]
        } else {
            d.monitors.iter().map(|m| RawMonitor { rect: rect_of(m.rect), primary: m.primary, dpi: m.dpi.unwrap_or(d.dpi) }).collect()
        };
        monitors::arrange(&raw)
    }

    /// 호출 기록 없이 화면 구성을 만든다 — `display` 와 `capture` 가 같이 쓴다.
    fn display_unrecorded(&self) -> Result<Display, DesktopError> {
        let list = self.monitor_list();
        let changed = self.script.display_after.iter().any(|c| c.at_ms <= self.st().now);
        let virtual_desk = match (changed, self.script.display.virtual_desk) {
            (false, Some(v)) => rect_of(v),
            _ => monitors::bounding_box(&list).unwrap_or(Rect { x: 0, y: 0, width: 0, height: 0 }),
        };
        monitors::build_display(&list, virtual_desk, self.grid)
    }

    /// 대본 파일을 읽는다. 호출은 `<대본>.calls.jsonl` 에 한 줄씩 덧붙인다(통합 시험이 프로세스 밖에서 읽는다).
    pub fn from_script(path: &Path) -> Result<Self, DesktopError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| DesktopError::Os(format!("fake script {}: {e}", path.display())))?;
        let script: FakeScript = serde_json::from_str(&text)
            .map_err(|e| DesktopError::Os(format!("fake script {}: {e}", path.display())))?;
        let mut log = path.as_os_str().to_owned();
        log.push(".calls.jsonl");
        let mut d = FakeDriver::new(script);
        d.log_path = Some(PathBuf::from(log));
        Ok(d)
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `focused_field`(UI Automation 칸 읽기)가 불린 횟수.
    pub fn field_reads(&self) -> usize {
        self.st().field_reads
    }

    /// 입력 호출 개수 — "입력 0" 단언에 쓴다.
    pub fn input_calls(&self) -> usize {
        self.calls().iter().filter(|c| c.is_input()).count()
    }

    /// 특정 입력 호출이 몇 번 있었는가.
    pub fn count(&self, pick: impl Fn(&FakeCall) -> bool) -> usize {
        self.calls().iter().filter(|c| pick(c)).count()
    }

    /// 시각이 지난 훅 이벤트를 순서대로 넣는다.
    fn deliver_hooks(&self) {
        let (bus, due) = {
            let mut st = self.st();
            let Some(bus) = st.interrupts.clone() else { return };
            let now = st.now;
            let due: Vec<FakeHookEvent> =
                self.script.hook.iter().skip(st.hooks_delivered).take_while(|e| e.at_ms <= now).cloned().collect();
            st.hooks_delivered += due.len();
            (bus, due)
        };
        for event in due {
            let at = event.at_ms;
            match event.kind.as_str() {
                "esc" => {
                    bus.observe_at(Input::Key { vk: VK_ESCAPE, down: true }, false, at);
                    bus.observe_at(Input::Key { vk: VK_ESCAPE, down: false }, false, at);
                }
                "key" => bus.observe_at(Input::Key { vk: 0x41, down: true }, false, at),
                "button" => bus.observe_at(Input::Button, false, at),
                "lost" => bus.lose_hooks(),
                _ => {}
            }
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record(&self, call: FakeCall) {
        if call.is_input() {
            self.st().input_seen = true;
        }
        if let Some(path) = &self.log_path {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{}", serde_json::to_string(&call).unwrap_or_default());
            }
        }
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push(call);
    }

    fn timed(list: &[FakeTimed], now: u64) -> isize {
        list.iter().filter(|t| t.at <= now).max_by_key(|t| t.at).map(|t| t.value).unwrap_or(0)
    }

    fn window_ref(&self, hwnd: isize) -> Option<WindowRef> {
        self.script.windows.iter().find(|w| w.hwnd == hwnd).map(|w| WindowRef {
            hwnd: w.hwnd,
            pid: w.pid,
            exe: w.exe.clone(),
            title: w.title.clone(),
        })
    }

    fn send_blocked(&self) -> Result<(), DesktopError> {
        if self.script.fail_send {
            Err(DesktopError::Os("SendInput sent 0 of 1 (the window may run as administrator)".into()))
        } else {
            Ok(())
        }
    }
}

fn rect_of(r: [i32; 4]) -> Rect {
    Rect { x: r[0], y: r[1], width: r[2], height: r[3] }
}

fn role_of(name: &str) -> Option<Role> {
    Some(match name {
        "button" => Role::Button,
        "switch" => Role::Switch,
        "link" => Role::Link,
        "checkbox" => Role::Checkbox,
        "tab" => Role::Tab,
        "radio" => Role::Radio,
        "menu" => Role::MenuItem,
        _ => return None,
    })
}

impl FakeDriver {
    fn control_under(&self, p: Point) -> Option<&FakeControl> {
        let gone = self.st().gone.clone();
        self.script.controls.iter().find(|c| {
            let r = rect_of(c.rect);
            !gone.contains(&c.id) && p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
        })
    }

    fn state_of(&self, c: &FakeControl) -> Option<bool> {
        let flipped = self.st().flipped.contains(&c.id);
        c.state.map(|s| if flipped { !s } else { s })
    }
}

impl DesktopDriver for FakeDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        self.record(FakeCall::Display);
        self.display_unrecorded()
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        Ok(self.monitor_list())
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        self.record(FakeCall::Capture { region: region.map(|r| [r.x, r.y, r.width, r.height]) });
        if let Some(why) = &self.script.capture_error {
            return Err(DesktopError::CaptureUnavailable(why.clone()));
        }
        if self.script.capture_fails_from.is_some_and(|from| self.st().now >= from) {
            return Err(DesktopError::CaptureUnavailable("the session is locked".into()));
        }
        if let Some(why) = &self.script.capture_error_after_input {
            if self.st().input_seen {
                return Err(DesktopError::CaptureUnavailable(why.clone()));
            }
        }
        let display = self.display_unrecorded()?;
        let area = region.unwrap_or(display.grid);
        let (w, h) = (area.width.max(0) as u32, area.height.max(0) as u32);
        // 모니터마다 색이 정해져 있으면(다중 모니터 시험) 격자 모니터의 색으로 채운다.
        let monitor_color = self.script.display.monitors.iter().find(|m| rect_of(m.rect) == display.grid).and_then(|m| m.color);
        let color = {
            let mut st = self.st();
            let after = st.input_seen.then_some(()).and(self.script.frames_after_input.as_ref());
            let (frames, n) = match after {
                Some(frames) => (frames, &mut st.next_after_frame),
                None => (&self.script.frames, &mut st.next_frame),
            };
            let c = if frames.is_empty() { [128, 128, 128] } else { frames[(*n).min(frames.len() - 1)].color };
            *n += 1;
            monitor_color.unwrap_or(c)
        };
        let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
        for _ in 0..(w as usize * h as usize) {
            bgra.extend_from_slice(&[color[2], color[1], color[0], 255]);
        }
        Ok(Frame { width: w, height: h, bgra })
    }

    fn cursor(&self) -> Result<Point, DesktopError> {
        self.record(FakeCall::Cursor);
        let st = self.st();
        // 사용자가 옮긴 위치가 엔진이 둔 위치를 이긴다(가로채기 흉내).
        let user = self
            .script
            .user
            .iter()
            .filter(|e| e.kind == "cursor" && e.at_ms <= st.now)
            .max_by_key(|e| e.at_ms)
            .and_then(|e| e.to);
        if let Some(to) = user {
            return Ok(Point { x: to[0], y: to[1] });
        }
        Ok(st.cursor.unwrap_or(Point { x: self.script.cursor[0], y: self.script.cursor[1] }))
    }

    fn foreground(&self) -> Option<WindowRef> {
        let st = self.st();
        let hwnd = match st.foreground_override {
            Some((from, hwnd)) if st.now >= from => hwnd,
            _ => Self::timed(&self.script.foreground, st.now),
        };
        drop(st);
        (hwnd != 0).then(|| self.window_ref(hwnd)).flatten()
    }

    fn focused_control(&self, _window: &WindowRef) -> Option<FocusRef> {
        let now = self.st().now;
        let hwnd = Self::timed(&self.script.focus, now);
        (hwnd != 0).then_some(FocusRef { hwnd })
    }

    fn window_at(&self, p: Point) -> Option<WindowRef> {
        self.script
            .windows
            .iter()
            .find(|w| {
                let r = rect_of(w.rect);
                r.width > 0 && p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
            })
            .and_then(|w| self.window_ref(w.hwnd))
    }

    fn integrity(&self, window: &WindowRef) -> Integrity {
        match self.script.windows.iter().find(|w| w.hwnd == window.hwnd).map(|w| w.integrity.as_str()) {
            Some("higher") => Integrity::Higher,
            Some("unknown") => Integrity::Unknown,
            _ => Integrity::Same,
        }
    }

    fn own_window_rects(&self) -> Vec<Rect> {
        self.script.own_rects.iter().map(|r| rect_of(*r)).collect()
    }

    fn is_own_window(&self, window: &WindowRef) -> bool {
        self.script.windows.iter().any(|w| w.hwnd == window.hwnd && w.own)
    }

    fn input_state(&self) -> InputState {
        let now = self.st().now;
        let active = |e: &&FakeUserEvent| e.at_ms <= now && e.hold_ms.map_or(true, |h| now < e.at_ms + h);
        let mut state = InputState::default();
        for e in self.script.user.iter().filter(active) {
            match e.kind.as_str() {
                "key" => state.keys.extend(e.vk),
                "button" => state.mouse_buttons |= e.mask.unwrap_or(1),
                _ => {}
            }
        }
        state
    }

    fn move_to(&self, p: Point) -> Result<(), DesktopError> {
        self.record(FakeCall::Move { to: p });
        self.send_blocked()?;
        self.st().cursor = Some(p);
        Ok(())
    }

    fn click(&self, button: Button, count: u8) -> Result<(), DesktopError> {
        self.record(FakeCall::Click { button, count });
        if self.script.fail_click {
            return Err(DesktopError::Os("SendInput sent 0 of 4 (the window may run as administrator)".into()));
        }
        self.send_blocked()?;
        let at = self.st().cursor;
        if let Some(c) = at.and_then(|p| self.control_under(p)) {
            let mut st = self.st();
            if c.flips_on_click {
                st.flipped.push(c.id.clone());
            }
            if c.gone_after_click {
                st.gone.push(c.id.clone());
            }
        }
        Ok(())
    }

    fn control_at(&self, p: Point, expect_window: &WindowRef) -> Option<Control> {
        let _ = expect_window;
        let c = self.control_under(p)?;
        let r = rect_of(c.rect);
        Some(Control {
            id: c.id.clone(),
            role: role_of(&c.role)?,
            name: c.name.clone(),
            center: Point { x: r.x + r.width / 2, y: r.y + r.height / 2 },
            rect: r,
            state: self.state_of(c),
        })
    }

    fn front_app_window(&self) -> Option<WindowRef> {
        self.script.windows.iter().find(|w| !w.own).and_then(|w| self.window_ref(w.hwnd))
    }

    fn activate(&self, window: &WindowRef) -> bool {
        self.record(FakeCall::Activate { hwnd: window.hwnd });
        let mut st = self.st();
        st.foreground_override = Some((st.now, window.hwnd));
        true
    }

    fn controls_in(&self, window: &WindowRef) -> Option<Vec<Rect>> {
        let frame = rect_of(self.script.windows.iter().find(|w| w.hwnd == window.hwnd)?.rect);
        let gone = self.st().gone.clone();
        Some(
            self.script
                .controls
                .iter()
                .filter(|c| !gone.contains(&c.id) && role_of(&c.role).is_some())
                .map(|c| rect_of(c.rect))
                .filter(|r| r.x >= frame.x && r.y >= frame.y && r.x < frame.x + frame.width && r.y < frame.y + frame.height)
                .collect(),
        )
    }

    fn bg_candidates(&self) -> Vec<Candidate> {
        self.script
            .windows
            .iter()
            .filter(|w| !w.own && !w.minimized)
            .filter_map(|w| Some(Candidate { window: self.window_ref(w.hwnd)?, start: w.start }))
            .collect()
    }

    fn bg_windows(&self, pid: u32, start: u64) -> Vec<(WindowRef, Rect)> {
        self.script
            .windows
            .iter()
            .filter(|w| !w.own && !w.minimized && w.pid == pid && w.start == start)
            .filter_map(|w| Some((self.window_ref(w.hwnd)?, rect_of(w.rect))))
            .collect()
    }

    fn bg_alive(&self, pid: u32, start: u64) -> bool {
        self.script.windows.iter().any(|w| w.pid == pid && w.start == start)
    }

    fn bg_capture(&self, pid: u32, start: u64) -> Result<(Frame, Rect), DesktopError> {
        let windows = self.bg_windows(pid, start);
        let region = crate::desktop::background::union(windows.iter().map(|(_, r)| *r))
            .ok_or_else(|| DesktopError::CaptureUnavailable("the target app has no window on screen".into()))?;
        let color = self.script.frames.first().map_or([128, 128, 128], |f| f.color);
        let changed = self.st().input_seen;
        let color = if changed { self.script.frames_after_input.as_ref().and_then(|f| f.first()).map_or(color, |f| f.color) } else { color };
        let now = self.st().now;
        let color = self.script.bg_frames_at.iter().filter(|f| f.at_ms <= now).max_by_key(|f| f.at_ms).map_or(color, |f| f.color);
        let bgra = [color[2], color[1], color[0], 255].repeat(region.width as usize * region.height as usize);
        Ok((Frame { width: region.width as u32, height: region.height as u32, bgra }, region))
    }

    fn bg_control(&self, _window: &WindowRef, p: Point) -> Option<Control> {
        self.control_at(p, _window)
    }

    fn bg_popups(&self, _pid: u32, _start: u64) -> usize {
        usize::from(self.st().menu_open)
    }

    fn bg_open_menus(&self, pid: u32, start: u64) -> OpenMenus {
        OpenMenus { windows: self.bg_popups(pid, start), inside: (!self.script.popups_unknown).then_some(0) }
    }

    fn bg_invoke_until(&self, window: &WindowRef, p: Point, cancel: &dyn Fn() -> bool) -> Invoked {
        if self.script.invoke_waits {
            while !cancel() {
                self.pause(20);
            }
            return Invoked::NotSent;
        }
        self.bg_invoke(window, p)
    }

    fn bg_invoke(&self, window: &WindowRef, p: Point) -> Invoked {
        if self.script.invoke_busy {
            return Invoked::NotSent;
        }
        match self.control_at(p, window) {
            Some(control) => {
                if self.script.invoke_opens_menu {
                    self.st().menu_open = control.role == Role::MenuItem;
                }
                self.record(FakeCall::Invoke { id: control.id });
                if self.script.invoke_takes_focus {
                    let mut st = self.st();
                    st.foreground_override = Some((st.now, window.hwnd));
                }
                Invoked::Done
            }
            None => Invoked::Unsupported,
        }
    }

    fn bg_post(&self, window: &WindowRef, message: &BgMsg) -> Result<(), DesktopError> {
        self.record(FakeCall::Post { hwnd: window.hwnd, message: format!("{message:?}") });
        self.send_blocked()
    }

    fn bg_typing_safe(&self, window: &WindowRef) -> bool {
        let key_posted = self.count(|c| matches!(c, FakeCall::Post { message, .. } if message.starts_with("Key"))) > 0;
        self.script.windows.iter().any(|w| w.hwnd == window.hwnd && !w.password && !(w.password_after_key && key_posted))
    }

    fn focused_field(&self, window: &WindowRef) -> Option<FieldRef> {
        match self.field_read(window) {
            FieldRead::Field(field) => Some(field),
            _ => None,
        }
    }

    fn field_read(&self, _window: &WindowRef) -> FieldRead {
        let now = {
            let mut st = self.st();
            st.field_reads += 1;
            st.now += self.script.field_cost_ms;
            st.now
        };
        let Some(field) = self.script.fields.iter().filter(|f| f.at <= now).max_by_key(|f| f.at) else { return FieldRead::Absent };
        match field.id.as_str() {
            "" => FieldRead::Absent,
            "?" => FieldRead::Unavailable,
            id => {
                let [x, y, width, height] = field.rect.unwrap_or_default();
                FieldRead::Field(FieldRef { id: id.to_string(), rect: Rect { x, y, width, height } })
            }
        }
    }

    fn control_state(&self, control: &Control, _window: &WindowRef) -> Result<Option<bool>, DesktopError> {
        let c = self.script.controls.iter().find(|c| c.id == control.id).ok_or(DesktopError::ControlGone)?;
        if self.st().gone.contains(&c.id) {
            return Err(DesktopError::ControlGone);
        }
        let polls = {
            let mut st = self.st();
            st.state_polls += 1;
            st.state_polls
        };
        if polls <= c.unreadable_polls {
            return Err(DesktopError::Os("control state was not readable in time".into()));
        }
        Ok(self.state_of(c))
    }

    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        self.record(FakeCall::Wheel { delta });
        self.send_blocked()
    }

    fn key_down(&self, key: Key) -> Result<(), DesktopError> {
        let n = {
            let mut st = self.st();
            st.key_downs += 1;
            st.key_downs - 1
        };
        if self.script.fail_key_down_at == Some(n) {
            return Err(DesktopError::Os("key_down failed".into()));
        }
        self.record(FakeCall::KeyDown { key });
        self.send_blocked()
    }

    fn key_up(&self, key: Key) -> Result<(), DesktopError> {
        let n = {
            let mut st = self.st();
            st.key_ups += 1;
            st.key_ups
        };
        if n <= self.script.fail_key_ups {
            return Err(DesktopError::Os("key_up failed".into()));
        }
        self.record(FakeCall::KeyUp { key });
        Ok(())
    }

    fn type_char(&self, unit: &TypeUnit) -> Result<(), DesktopError> {
        self.record(FakeCall::Type { unit: unit.clone() });
        self.send_blocked()
    }

    fn open(&self, app: KnownApp) -> Result<OpenResult, DesktopError> {
        self.record(FakeCall::Open { app });
        if let Some(brings) = &self.script.open_brings {
            if let Some(w) = self.script.windows.iter().find(|w| w.exe.eq_ignore_ascii_case(&brings.exe)) {
                let mut st = self.st();
                let at = st.now + brings.after_ms;
                st.foreground_override = Some((at, w.hwnd));
            }
        }
        Ok(OpenResult { expect_exe: self.script.open_expect.clone() })
    }

    fn start_input_monitor(&self, bus: std::sync::Arc<InterruptBus>) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        if self.script.hook_install_fails {
            return Err(DesktopError::Os("could not install the emergency stop watcher".into()));
        }
        self.attach_interrupts(&bus);
        Ok(Box::new(()))
    }

    fn attach_interrupts(&self, bus: &std::sync::Arc<InterruptBus>) {
        self.st().interrupts = Some(bus.clone());
        self.deliver_hooks();
    }

    fn pause(&self, ms: u64) {
        self.st().now += ms;
        self.deliver_hooks();
    }

    fn now_ms(&self) -> u64 {
        self.st().now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(frames: &str) -> FakeScript {
        serde_json::from_str(&format!(
            r#"{{"display":{{"primary":[0,0,8,4]}},"frames":{frames},"cursor":[3,2]}}"#
        ))
        .unwrap()
    }

    #[test]
    fn frames_are_consumed_then_the_last_repeats() {
        let d = FakeDriver::new(script(r#"[{"color":[255,0,0]},{"color":[0,0,255]}]"#));
        let a = d.capture(None).unwrap();
        assert_eq!((a.width, a.height), (8, 4));
        assert_eq!(&a.bgra[0..4], &[0, 0, 255, 255], "BGRA 로 빨강");
        let b = d.capture(None).unwrap();
        assert_eq!(&b.bgra[0..4], &[255, 0, 0, 255]);
        let c = d.capture(None).unwrap();
        assert_eq!(&c.bgra[0..4], &[255, 0, 0, 255], "마지막 프레임을 반복한다");
    }

    #[test]
    fn calls_are_recorded_and_capture_error_is_reported() {
        let mut s = script("[]");
        s.capture_error = Some("locked".into());
        let d = FakeDriver::new(s);
        assert!(matches!(d.capture(None), Err(DesktopError::CaptureUnavailable(m)) if m == "locked"));
        assert_eq!(d.display().unwrap().primary.width, 8);
        assert_eq!(d.cursor().unwrap(), Point { x: 3, y: 2 });
        assert_eq!(d.calls().len(), 3);
        assert_eq!(d.input_calls(), 0);
    }

    #[test]
    fn script_file_logs_calls_next_to_itself() {
        let dir = std::env::temp_dir().join(format!("cc-fake-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("script.json");
        std::fs::write(&file, r#"{"display":{"primary":[0,0,2,2]}}"#).unwrap();
        let d = FakeDriver::from_script(&file).unwrap();
        d.capture(Some(Rect { x: 0, y: 0, width: 1, height: 1 })).unwrap();
        let log = std::fs::read_to_string(dir.join("script.json.calls.jsonl")).unwrap();
        assert!(log.contains("\"op\":\"capture\""), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
