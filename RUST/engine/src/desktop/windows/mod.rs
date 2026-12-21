//! Windows 드라이버 — 캡처·커서·디스플레이(P1), 포커스·입력·앱 실행(P2b), 컨트롤 읽기(P3 `uia`).
pub mod ffi;
mod apps;
mod capture;
mod focus;
mod input;
mod uia;

use super::contract::KnownApp;
use super::driver::{
    Button, Control, DesktopDriver, DesktopError, Display, FieldRef, FocusRef, Frame, InputState, Integrity, Key, OpenResult, Point,
    Rect, TypeUnit, WindowRef,
};
use super::geometry;

pub struct WindowsDriver;

impl WindowsDriver {
    pub fn new() -> Result<Self, DesktopError> {
        ffi::ensure_dpi_awareness();
        Ok(WindowsDriver)
    }
}

impl DesktopDriver for WindowsDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        let primary = Rect { x: 0, y: 0, width: ffi::metric(ffi::SM_CXSCREEN), height: ffi::metric(ffi::SM_CYSCREEN) };
        let virtual_desk = Rect {
            x: ffi::metric(ffi::SM_XVIRTUALSCREEN),
            y: ffi::metric(ffi::SM_YVIRTUALSCREEN),
            width: ffi::metric(ffi::SM_CXVIRTUALSCREEN),
            height: ffi::metric(ffi::SM_CYVIRTUALSCREEN),
        };
        if primary.width <= 0 || primary.height <= 0 {
            return Err(DesktopError::CaptureUnavailable("no display".into()));
        }
        Ok(Display { primary, virtual_desk, dpi: ffi::system_dpi() })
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

    fn focused_field(&self, window: &WindowRef) -> Option<FieldRef> {
        uia::focused_field(window.pid)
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
        apps::open(app)
    }

    fn pause(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn now_ms(&self) -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
    }
}
