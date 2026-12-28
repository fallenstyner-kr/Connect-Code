//! 플랫폼 경계. 위쪽 모듈(contract·effect·guard·runner·review)은 이 트레이트만 안다.

use super::background::{BgMsg, Candidate, Invoked, OpenMenus};
use super::contract::KnownApp;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 화면 구성 — 물리 픽셀(Per-Monitor DPI V2). 다중 모니터에서 원점이 음수일 수 있는 것은 가상 데스크톱이고,
/// 주 모니터는 항상 (0,0) 에서 시작한다(Windows 규약). 그래도 Rect 로 들고 다닌다.
///
/// 0..1000 격자는 `grid`(마지막 스크린샷의 모니터, 처음에는 주 모니터)에 대응한다 — `primary` 가 아니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    /// 실제 주 모니터.
    pub primary: Rect,
    /// 격자가 대응하는 모니터. 좌표 변환·캡처·대상 고정은 모두 이 사각형을 쓴다.
    pub grid: Rect,
    pub virtual_desk: Rect,
    /// 격자 모니터의 실효 DPI.
    pub dpi: u32,
    /// 모니터 구성 지문(`monitors::layout_hash`) — 모니터를 끄거나 꽂거나 배열·배율을 바꾸면 달라진다.
    pub layout: u64,
}

/// 모니터 하나 — 번호는 왼쪽→오른쪽, 위→아래로 1부터(`monitors::arrange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: u32,
    pub rect: Rect,
    pub primary: bool,
    pub dpi: u32,
}

/// 격자 모니터 선택 — 사각형과 구성 지문이 모두 지금과 맞아야 유효하다(맞지 않으면 `DisplayChanged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSel {
    pub rect: Rect,
    pub layout: u64,
}

/// 캡처 결과 — 위에서 아래로, BGRA 8bit.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 픽셀은 화면 내용이라 로그에 싣지 않는다.
        write!(f, "Frame {}x{}", self.width, self.height)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    #[error("screen capture is unavailable: {0}")]
    CaptureUnavailable(String),
    #[error("the display changed")]
    DisplayChanged,
    #[error("Windows API failed: {0}")]
    Os(String),
    #[error("not supported on this platform")]
    Unsupported,
    /// 컨트롤을 다시 찾을 수 없다(사라졌거나 다른 것으로 바뀜) — 상태 확인(P3)이 쓴다.
    #[error("the control is gone")]
    ControlGone,
    #[error("dry run: input is blocked")]
    DryRunBlocked,
}

/// 읽기만 안쪽 드라이버에 맡기고 모든 입력·실행을 거절한다(P4-9). Dry-run 경로에는 이 드라이버만 넘어간다 —
/// 새 코드가 실수로 `click` 을 불러도 OS 에 닿지 않는다.
pub struct DryRunDriver(pub std::sync::Arc<dyn DesktopDriver>);

impl DesktopDriver for DryRunDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        self.0.display()
    }
    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        self.0.capture(region)
    }
    fn cursor(&self) -> Result<Point, DesktopError> {
        self.0.cursor()
    }
    fn foreground(&self) -> Option<WindowRef> {
        self.0.foreground()
    }
    fn focused_control(&self, window: &WindowRef) -> Option<FocusRef> {
        self.0.focused_control(window)
    }
    fn window_at(&self, p: Point) -> Option<WindowRef> {
        self.0.window_at(p)
    }
    fn integrity(&self, window: &WindowRef) -> Integrity {
        self.0.integrity(window)
    }
    fn is_own_window(&self, window: &WindowRef) -> bool {
        self.0.is_own_window(window)
    }
    fn own_window_rects(&self) -> Vec<Rect> {
        self.0.own_window_rects()
    }
    fn input_state(&self) -> InputState {
        self.0.input_state()
    }
    fn control_at(&self, p: Point, expect_window: &WindowRef) -> Option<Control> {
        self.0.control_at(p, expect_window)
    }
    fn focused_field(&self, window: &WindowRef) -> Option<FieldRef> {
        self.0.focused_field(window)
    }
    fn field_read(&self, window: &WindowRef) -> FieldRead {
        self.0.field_read(window)
    }
    fn control_state(&self, control: &Control, window: &WindowRef) -> Result<Option<bool>, DesktopError> {
        self.0.control_state(control, window)
    }
    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        self.0.monitors()
    }
    fn move_to(&self, _: Point) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn click(&self, _: Button, _: u8) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn wheel(&self, _: i32) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn key_down(&self, _: Key) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn key_up(&self, _: Key) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn type_char(&self, _: &TypeUnit) -> Result<(), DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn open(&self, _: KnownApp) -> Result<OpenResult, DesktopError> {
        Err(DesktopError::DryRunBlocked)
    }
    fn pause(&self, ms: u64) {
        self.0.pause(ms)
    }
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }
}

/// 최상위 창. `exe` 는 파일 이름만 — 전체 경로(사용자 폴더)는 들고 다니지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRef {
    /// 최상위 창 (`GA_ROOT`).
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    /// 카드 표시용. 모델에게 보내는 결과에는 넣지 않는다.
    pub title: String,
}

/// 키 입력이 가는 칸 (`GetGUIThreadInfo.hwndFocus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusRef {
    pub hwnd: isize,
}

/// 읽을 수 있는 컨트롤의 종류 — 이 일곱 가지만 읽는다. 입력 칸·콤보·스피너·창은 읽지 않는다(P3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Button,
    Switch,
    Link,
    Checkbox,
    Tab,
    Radio,
    MenuItem,
}

impl Role {
    /// 결과 JSON 의 영어 이름.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Button => "button",
            Role::Switch => "switch",
            Role::Link => "link",
            Role::Checkbox => "checkbox",
            Role::Tab => "tab",
            Role::Radio => "radio",
            Role::MenuItem => "menu item",
        }
    }
}

/// 화면 점에서 읽은 컨트롤 하나. **내용(값·입력한 글)은 없다** — 이름·종류·상태뿐이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    /// 불투명 식별자(런타임 id + 창) — 이름이 아니다.
    pub id: String,
    pub role: Role,
    /// 1..=96 자. 공백뿐이거나 더 길면 컨트롤을 읽지 않은 것으로 친다.
    pub name: String,
    /// 물리 화면 픽셀.
    pub center: Point,
    pub rect: Rect,
    /// 토글·선택·펼침 상태. 패턴이 없으면 `None` — 추정하지 않는다.
    pub state: Option<bool>,
}

/// 키보드 포커스가 있는 칸 — 이름·종류·내용은 읽지 않는다. 같은 칸인지 비교하는 데만 쓴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRef {
    pub id: String,
    pub rect: Rect,
}

/// 포커스 칸 읽기의 결과 — "칸이 없다"와 "제때 못 읽었다"를 가른다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldRead {
    Field(FieldRef),
    Absent,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Button {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Same,
    Higher,
    Unknown,
}

/// 지금 눌린 키(VK 8..=222, 게임패드 0xC3..=0xDA 제외)와 마우스 버튼.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputState {
    pub keys: Vec<u8>,
    /// bit0 L, bit1 R, bit2 M, bit3 X1, bit4 X2.
    pub mouse_buttons: u8,
}

/// 가상 키 + 확장 키 여부.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Key {
    pub vk: u16,
    pub extended: bool,
}

/// 입력 단위: 유니코드 글자(UTF-16 코드 유닛 1~2개) 또는 Enter/Tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum TypeUnit {
    Units(Vec<u16>),
    Enter,
    Tab,
}

/// 실행 뒤 앞으로 올 것으로 예상되는 프로그램 (ACT-12). 모르면 `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenResult {
    pub expect_exe: Vec<String>,
}

pub trait DesktopDriver: Send + Sync {
    // ── P1: 화면 읽기
    fn display(&self) -> Result<Display, DesktopError>;
    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError>;
    fn cursor(&self) -> Result<Point, DesktopError>;
    // ── P2b: 상태 읽기
    fn foreground(&self) -> Option<WindowRef>;
    fn focused_control(&self, window: &WindowRef) -> Option<FocusRef>;
    fn window_at(&self, p: Point) -> Option<WindowRef>;
    fn integrity(&self, window: &WindowRef) -> Integrity;
    fn is_own_window(&self, window: &WindowRef) -> bool;
    /// 캡처에 그대로 찍히는 Connect Code 자기 창의 사각형들 — 모델에 보내기 전에 검게 칠한다. 기본은 없음.
    fn own_window_rects(&self) -> Vec<Rect> {
        Vec::new()
    }
    fn input_state(&self) -> InputState;
    // ── P3: UI Automation(읽기 전용). 읽을 수 없으면 `None` — 호출하는 쪽은 "모른다"로 다룬다.
    /// 화면 점 `p` 의 컨트롤. 다른 창이거나 권한·앱 미지원·읽지 않는 종류면 `None`.
    fn control_at(&self, p: Point, expect_window: &WindowRef) -> Option<Control> {
        let _ = (p, expect_window);
        None
    }
    /// 키보드 포커스 칸. 앞 창 자체에 포커스가 있으면 `None`.
    fn focused_field(&self, window: &WindowRef) -> Option<FieldRef> {
        let _ = window;
        None
    }
    /// `focused_field` 와 같되, 제때 못 읽은 것을 따로 알린다.
    fn field_read(&self, window: &WindowRef) -> FieldRead {
        self.focused_field(window).map_or(FieldRead::Absent, FieldRead::Field)
    }
    /// 같은 컨트롤의 지금 상태. 컨트롤을 다시 찾을 수 없으면 `Err(ControlGone)`.
    fn control_state(&self, control: &Control, window: &WindowRef) -> Result<Option<bool>, DesktopError> {
        let _ = (control, window);
        Ok(None)
    }
    /// 연결된 모니터 목록(번호 순). 기본 구현은 `display()` 의 격자 모니터 하나다.
    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        let d = self.display()?;
        Ok(vec![MonitorInfo { index: 1, rect: d.primary, primary: true, dpi: d.dpi }])
    }
    // ── P2b: 입력 (실제 입력은 실기 절차에서만 — 시험은 FakeDriver)
    fn move_to(&self, p: Point) -> Result<(), DesktopError>;
    /// 현재 커서 위치에서. 누름·뗌 쌍을 `count` 번 한 번에 보낸다.
    fn click(&self, button: Button, count: u8) -> Result<(), DesktopError>;
    /// `WHEEL_DELTA`(120) 단위, 양수 = 위.
    fn wheel(&self, delta: i32) -> Result<(), DesktopError>;
    fn key_down(&self, key: Key) -> Result<(), DesktopError>;
    fn key_up(&self, key: Key) -> Result<(), DesktopError>;
    fn type_char(&self, unit: &TypeUnit) -> Result<(), DesktopError>;
    fn open(&self, app: KnownApp) -> Result<OpenResult, DesktopError>;
    /// `open` 과 같되 여는 동안 `cancel` 이 참이 되면 기다리지 않고 돌아온다.
    fn open_until(&self, app: KnownApp, cancel: &dyn Fn() -> bool) -> Result<OpenResult, DesktopError> {
        let _ = cancel;
        self.open(app)
    }
    // ── P4-4: 긴급 중단 감시
    /// 사용자 입력 감시를 시작한다. 돌려준 값을 드롭하면 끝난다. 시작할 수 없으면 오류 — 비상 정지 없이는 입력을 보내지 않는다(결정 E-4).
    fn start_input_monitor(&self, bus: std::sync::Arc<super::interrupt::InterruptBus>) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        let _ = bus;
        Ok(Box::new(()))
    }
    /// 이 드라이버가 감시 상태를 알아야 할 때(시험용 대본이 사용자 입력을 흉내 낸다).
    fn attach_interrupts(&self, bus: &std::sync::Arc<super::interrupt::InterruptBus>) {
        let _ = bus;
    }
    // ── P4-2: 번호 선택
    /// 사용자가 보던 앱 창 — Connect Code 가 아닌 맨 앞 창.
    fn front_app_window(&self) -> Option<WindowRef> {
        None
    }
    /// 창을 앞으로. 입력은 보내지 않는다. 실패하면 `false`.
    fn activate(&self, window: &WindowRef) -> bool {
        let _ = window;
        false
    }
    /// 창 안의 누를 수 있는 컨트롤 사각형(물리 픽셀). 읽지 못하면 `None`.
    fn controls_in(&self, window: &WindowRef) -> Option<Vec<Rect>> {
        let _ = window;
        None
    }
    // ── P4-8: 백그라운드 모드. 기본 구현은 "할 수 없음"이다.
    /// 연결할 수 있는 앱 창들.
    fn bg_candidates(&self) -> Vec<Candidate> {
        Vec::new()
    }
    /// 대상 프로세스의 보이는 창들(앞에서 뒤). 프로세스가 바뀌었으면 비어 있다.
    fn bg_windows(&self, pid: u32, start: u64) -> Vec<(WindowRef, Rect)> {
        let _ = (pid, start);
        Vec::new()
    }
    /// 대상 프로세스가 아직 살아 있는가 — 창이 최소화됐어도 참이다.
    fn bg_alive(&self, pid: u32, start: u64) -> bool {
        !self.bg_windows(pid, start).is_empty()
    }
    /// 대상 창만 그린 화면과 그 영역.
    fn bg_capture(&self, pid: u32, start: u64) -> Result<(Frame, Rect), DesktopError> {
        let _ = (pid, start);
        Err(DesktopError::Unsupported)
    }
    fn bg_control(&self, window: &WindowRef, p: Point) -> Option<Control> {
        let _ = (window, p);
        None
    }
    fn bg_invoke(&self, window: &WindowRef, p: Point) -> Invoked {
        let _ = (window, p);
        Invoked::Unsupported
    }
    /// `bg_invoke` 와 같되 기다리는 동안 `cancel` 이 참이 되면 아직 누르지 않은 요청을 거둔다.
    fn bg_invoke_until(&self, window: &WindowRef, p: Point, cancel: &dyn Fn() -> bool) -> Invoked {
        let _ = cancel;
        self.bg_invoke(window, p)
    }
    /// 대상 앱에 열려 있는 메뉴·펼침 목록의 수. 앞 창을 바꾸면 닫히므로, 늘었으면 원래 창을 바로 되돌리지 않는다.
    fn bg_popups(&self, pid: u32, start: u64) -> usize {
        let _ = (pid, start);
        0
    }
    /// `bg_popups` 와 같되 따로 뜬 창과 창 안에 그려진 것을 나눠, 읽지 못한 것을 "없음" 과 가른다.
    fn bg_open_menus(&self, pid: u32, start: u64) -> OpenMenus {
        OpenMenus { windows: 0, inside: Some(self.bg_popups(pid, start)) }
    }
    fn bg_post(&self, window: &WindowRef, message: &BgMsg) -> Result<(), DesktopError> {
        let _ = (window, message);
        Err(DesktopError::Unsupported)
    }
    /// 이 창에 글을 넣어도 되는가(비밀번호 칸이 아니다). 모르면 `false`.
    fn bg_typing_safe(&self, window: &WindowRef) -> bool {
        let _ = window;
        false
    }
    // ── 시계: 실행기의 대기를 FakeDriver 에서 실제로 기다리지 않고 시험하려고 드라이버에 둔다.
    fn pause(&self, ms: u64);
    fn now_ms(&self) -> u64;
}

/// 실행 환경의 드라이버를 고른다.
///
/// `CONNECT_DESKTOP_FAKE`(시험용 가짜 드라이버)는 **디버그 빌드에서만** 읽는다 — 릴리스 산출물은 이 변수를
/// 무시한다. 사용자 환경의 환경 변수로 입력 경로를 바꿀 수 없게 하려는 것이다.
pub fn current() -> Result<Box<dyn DesktopDriver>, DesktopError> {
    current_with(None)
}

/// `current` 와 같되 격자 모니터를 정한다. `display()` 는 그 모니터를 `grid` 로 채우고, `capture(None)` 은 그 모니터 전체를 찍는다.
/// 선택이 지금 구성과 맞지 않으면(모니터가 빠짐·배열 변경) `display()` 가 `DisplayChanged` 를 돌려준다.
pub fn current_with(grid: Option<GridSel>) -> Result<Box<dyn DesktopDriver>, DesktopError> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("CONNECT_DESKTOP_FAKE") {
        return Ok(Box::new(fake::FakeDriver::from_script(std::path::Path::new(&path))?.with_grid(grid)));
    }
    #[cfg(windows)]
    {
        Ok(Box::new(crate::desktop::windows::WindowsDriver::with_grid(grid)?))
    }
    // macOS·Linux 는 `desktop.experimentalUnix` 를 켠 때만 여기까지 온다(`mod.rs::platform_supported`).
    #[cfg(target_os = "linux")]
    {
        crate::desktop::unix::linux_driver(grid)
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(crate::desktop::unix::mac::MacDriver::new(grid)))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = grid;
        Err(DesktopError::Unsupported)
    }
}

#[cfg(any(test, debug_assertions))]
pub mod fake;

/// 릴리스 빌드는 시험용 환경 변수를 읽지 않는다 — 사용자 환경의 변수로 입력 경로를 바꿀 수 없다.
/// `cargo test --release -p connect-engine --lib release_ignores` 로 돌린다.
#[cfg(all(test, not(debug_assertions)))]
mod release_tests {
    #[test]
    fn release_ignores_the_fake_driver_variable() {
        let script = std::env::temp_dir().join(format!("fake-release-{}.json", uuid::Uuid::new_v4().simple()));
        std::fs::write(&script, r#"{"display":{"primary":[0,0,8,8]}}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let driver = super::current();
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let _ = std::fs::remove_file(&script);
        // 실제 드라이버(Windows)이거나 지원하지 않는 OS 오류다 — 가짜 드라이버가 만들어졌다면 호출 기록 파일이 생긴다.
        if let Ok(d) = driver {
            let _ = d.display();
        }
        let mut log = script.as_os_str().to_owned();
        log.push(".calls.jsonl");
        assert!(!std::path::Path::new(&log).exists(), "릴리스 빌드가 가짜 드라이버를 읽었다");
    }

    #[test]
    fn release_ignores_the_expose_variable() {
        std::env::set_var(crate::desktop::EXPOSE_ACT_ENV, "1");
        let exposed = crate::desktop::act_exposed();
        std::env::remove_var(crate::desktop::EXPOSE_ACT_ENV);
        assert_eq!(exposed, crate::desktop::ACT_EXPOSED, "릴리스 빌드는 노출 환경 변수를 무시해야 한다");
    }
}
