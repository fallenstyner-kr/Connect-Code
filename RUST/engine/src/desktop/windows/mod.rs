//! Windows 드라이버 — 캡처·커서·디스플레이(P1), 포커스·입력·앱 실행(P2b), 컨트롤 읽기(P3 `uia`).
pub mod ffi;
pub mod apps;
mod bg;
pub mod wic;
pub mod wgc;
mod capture;
mod focus;
mod input;
mod input_watch;
mod uia;

use super::background::{BgMsg, Candidate, Invoked, OpenMenus};
use super::contract::KnownApp;
use super::driver::{
    Button, Control, DesktopDriver, DesktopError, Display, FieldRef, FocusRef, Frame, GridSel, InputState, Integrity, Key, MonitorInfo,
    OpenResult, Point, Rect, TypeUnit, WindowRef,
};
use super::{geometry, monitors};

pub struct WindowsDriver {
    /// 격자 모니터 선택 — 없으면 주 모니터.
    grid: Option<GridSel>,
}

impl WindowsDriver {
    pub fn new() -> Result<Self, DesktopError> {
        Self::with_grid(None)
    }

    pub fn with_grid(grid: Option<GridSel>) -> Result<Self, DesktopError> {
        ffi::ensure_dpi_awareness();
        Ok(WindowsDriver { grid })
    }

    /// 운영체제의 모니터 목록을 번호 순으로. 열거가 비면(드문 세션) 주 모니터 하나로 대신한다.
    fn monitor_list(&self) -> Vec<MonitorInfo> {
        let raw: Vec<monitors::RawMonitor> = ffi::list_monitors()
            .into_iter()
            .map(|m| monitors::RawMonitor { rect: Rect { x: m.x, y: m.y, width: m.width, height: m.height }, primary: m.primary, dpi: m.dpi })
            .collect();
        let list = monitors::arrange(&raw);
        if !list.is_empty() {
            return list;
        }
        let primary = Rect { x: 0, y: 0, width: ffi::metric(ffi::SM_CXSCREEN), height: ffi::metric(ffi::SM_CYSCREEN) };
        monitors::arrange(&[monitors::RawMonitor { rect: primary, primary: true, dpi: ffi::system_dpi() }])
    }
}

impl DesktopDriver for WindowsDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        let list = self.monitor_list();
        let virtual_desk = Rect {
            x: ffi::metric(ffi::SM_XVIRTUALSCREEN),
            y: ffi::metric(ffi::SM_YVIRTUALSCREEN),
            width: ffi::metric(ffi::SM_CXVIRTUALSCREEN),
            height: ffi::metric(ffi::SM_CYVIRTUALSCREEN),
        };
        monitors::build_display(&list, virtual_desk, self.grid)
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        let list = self.monitor_list();
        if list.is_empty() {
            return Err(DesktopError::CaptureUnavailable("no display".into()));
        }
        Ok(list)
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        capture::capture(self.display()?, region)
    }

    fn cursor(&self) -> Result<Point, DesktopError> {
        ffi::cursor_pos()
            .map(|p| Point { x: p.x, y: p.y })
            .ok_or_else(|| DesktopError::Os("GetCursorPos failed".into()))
    }

    fn foreground(&self) -> Option<WindowRef> {
        focus::foreground()
    }

    fn focused_control(&self, window: &WindowRef) -> Option<FocusRef> {
        focus::focused_control(window)
    }

    fn window_at(&self, p: Point) -> Option<WindowRef> {
        focus::window_at(p)
    }

    fn integrity(&self, window: &WindowRef) -> Integrity {
        focus::integrity(window)
    }

    fn is_own_window(&self, window: &WindowRef) -> bool {
        focus::is_own_window(window)
    }

    fn own_window_rects(&self) -> Vec<Rect> {
        focus::own_window_rects()
    }

    fn input_state(&self) -> InputState {
        input::input_state()
    }

    fn control_at(&self, p: Point, expect_window: &WindowRef) -> Option<Control> {
        // 점의 최상위 창이 기록한 창과 같아야 하고, Connect Code 자신의 창은 읽지 않는다.
        if ffi::root_window_at(p.x, p.y) != Some(expect_window.hwnd) || focus::is_own_window(expect_window) {
            return None;
        }
        uia::control_at(p, ffi::current_pid())
    }

    fn front_app_window(&self) -> Option<WindowRef> {
        focus::front_app_window()
    }

    fn activate(&self, window: &WindowRef) -> bool {
        ffi::activate_window(window.hwnd)
    }

    fn controls_in(&self, window: &WindowRef) -> Option<Vec<Rect>> {
        uia::controls_in(window.hwnd, ffi::current_pid())
    }

    fn bg_candidates(&self) -> Vec<Candidate> {
        bg::candidates()
    }

    fn bg_windows(&self, pid: u32, start: u64) -> Vec<(WindowRef, Rect)> {
        bg::windows_of(pid, start)
    }

    fn bg_alive(&self, pid: u32, start: u64) -> bool {
        ffi::process_start(pid) == Some(start)
    }

    fn bg_capture(&self, pid: u32, start: u64) -> Result<(Frame, Rect), DesktopError> {
        bg::capture(pid, start)
    }

    fn bg_popups(&self, pid: u32, start: u64) -> usize {
        let open = self.bg_open_menus(pid, start);
        open.windows + open.inside.unwrap_or(0)
    }

    fn bg_open_menus(&self, pid: u32, start: u64) -> OpenMenus {
        bg::popups(pid, start)
    }

    fn bg_control(&self, window: &WindowRef, p: Point) -> Option<Control> {
        uia::control_in(window.hwnd, p, ffi::current_pid())
    }

    fn bg_invoke(&self, window: &WindowRef, p: Point) -> Invoked {
        self.bg_invoke_until(window, p, &|| false)
    }

    fn bg_invoke_until(&self, window: &WindowRef, p: Point, cancel: &dyn Fn() -> bool) -> Invoked {
        uia::invoke_in(window.hwnd, p, ffi::current_pid(), cancel)
    }

    fn bg_post(&self, window: &WindowRef, message: &BgMsg) -> Result<(), DesktopError> {
        bg::post(window.hwnd, message)
    }

    fn bg_typing_safe(&self, window: &WindowRef) -> bool {
        bg::typing_safe(window.hwnd)
    }

    fn focused_field(&self, window: &WindowRef) -> Option<FieldRef> {
        uia::focused_field(window.pid)
    }

    fn field_read(&self, window: &WindowRef) -> super::driver::FieldRead {
        uia::field_read(window.pid)
    }

    fn control_state(&self, control: &Control, window: &WindowRef) -> Result<Option<bool>, DesktopError> {
        let _ = window;
        match uia::state_of(control, ffi::current_pid()) {
            uia::StateRead::Now(state) => Ok(state),
            uia::StateRead::Gone => Err(DesktopError::ControlGone),
            // 사라진 것이 아니라 제때 읽지 못한 것이다 — 호출한 쪽이 다시 읽어 본다.
            uia::StateRead::Unavailable => Err(DesktopError::Os("control state was not readable in time".into())),
        }
    }

    fn move_to(&self, p: Point) -> Result<(), DesktopError> {
        let (ax, ay) = geometry::to_absolute(&self.display()?.virtual_desk, p);
        ffi::mouse_move_abs(ax, ay).map_err(DesktopError::Os)
    }

    fn click(&self, button: Button, count: u8) -> Result<(), DesktopError> {
        ffi::mouse_buttons(button == Button::Right, count).map_err(DesktopError::Os)
    }

    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        ffi::mouse_wheel(delta).map_err(DesktopError::Os)
    }

    fn key_down(&self, key: Key) -> Result<(), DesktopError> {
        ffi::key(key.vk, key.extended, false).map_err(DesktopError::Os)
    }

    fn key_up(&self, key: Key) -> Result<(), DesktopError> {
        ffi::key(key.vk, key.extended, true).map_err(DesktopError::Os)
    }

    fn type_char(&self, unit: &TypeUnit) -> Result<(), DesktopError> {
        let result = match unit {
            TypeUnit::Units(units) => ffi::unicode_units(units),
            TypeUnit::Enter => ffi::key(0x0D, false, false).and_then(|_| ffi::key(0x0D, false, true)),
            TypeUnit::Tab => ffi::key(0x09, false, false).and_then(|_| ffi::key(0x09, false, true)),
        };
        result.map_err(DesktopError::Os)
    }

    fn open(&self, app: KnownApp) -> Result<OpenResult, DesktopError> {
        apps::open(app, &|| false)
    }

    fn open_until(&self, app: KnownApp, cancel: &dyn Fn() -> bool) -> Result<OpenResult, DesktopError> {
        apps::open(app, cancel)
    }

    fn start_input_monitor(
        &self,
        bus: std::sync::Arc<super::interrupt::InterruptBus>,
    ) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        Ok(Box::new(input_watch::InputWatch::start(bus)?))
    }

    fn pause(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn now_ms(&self) -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
    }
}
