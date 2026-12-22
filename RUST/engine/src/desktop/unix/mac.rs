//! macOS — CoreGraphics 를 직접 부른다(새 의존성 없음). **실기에서 돌리지 않았다.**
//! 주 모니터만 다룬다. 좌표 단위는 **물리 픽셀**(Retina 는 점의 2배)이고 입력을 보낼 때 점으로 되돌린다.
//! 권한: 화면 기록(캡처·창 제목)과 손쉬운 사용(입력). 접근성(AX) 컨트롤 읽기는 없다.
//!
//! `CGDisplayCreateImage` 는 macOS 14 에서 폐기 예정, 15 에서는 ScreenCaptureKit 으로 대체됐다.
//! 반환이 없으면 캡처 불가로 알린다.
use super::common;
use crate::desktop::contract::{Folder, KnownApp};
use crate::desktop::driver::*;
use crate::desktop::interrupt::{Input, InterruptBus, VK_ESCAPE};
use crate::desktop::monitors::{self, RawMonitor};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: Ref);
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
    fn CFNumberGetValue(number: Ref, kind: isize, out: *mut c_void) -> u8;
    fn CFStringGetCString(string: Ref, buffer: *mut u8, size: isize, encoding: u32) -> u8;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGWindowOwnerPID: Ref;
    static kCGWindowOwnerName: Ref;
    static kCGWindowName: Ref;
    static kCGWindowNumber: Ref;
    static kCGWindowBounds: Ref;
    static kCGWindowLayer: Ref;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGDisplayModeRelease(mode: Ref);
    fn CGDisplayCreateImage(display: u32) -> Ref;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageGetBytesPerRow(image: Ref) -> usize;
    fn CGImageGetBitsPerPixel(image: Ref) -> usize;
    fn CGImageGetDataProvider(image: Ref) -> Ref;
    fn CGImageRelease(image: Ref);
    fn CGDataProviderCopyData(provider: Ref) -> Ref;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> Ref;
    fn CGRectMakeWithDictionaryRepresentation(dict: Ref, rect: *mut CGRect) -> bool;
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventGetLocation(event: Ref) -> CGPoint;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: CGPoint, button: u32) -> Ref;
    fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, count: u32, first: i32, second: i32, third: i32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, keycode: u16, down: bool) -> Ref;
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, units: *const u16);
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: Ref);
    fn CGEventSourceKeyState(state: i32, keycode: u16) -> bool;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

/// `kCGEventSourceStateHIDSystemState` — 실제 장치의 상태.
const HID_STATE: i32 = 1;
const ESC_KEYCODE: u16 = 53;
/// 우리가 `Esc` 를 보낸 직후에는 감시가 그것을 사용자 것으로 세지 않는다.
const OWN_ESC_GRACE_MS: u64 = 250;

static OWN_ESC_AT: AtomicU64 = AtomicU64::new(0);

fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// 소유한 CoreFoundation 객체 — 드롭하면 놓는다.
struct Owned(Ref);

impl Owned {
    fn new(object: Ref) -> Option<Self> {
        (!object.is_null()).then_some(Owned(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `new` 가 null 이 아닌 것을 확인했고, "Create/Copy" 로 얻은 것만 담는다.
        unsafe { CFRelease(self.0) }
    }
}

pub struct MacDriver {
    grid: Option<GridSel>,
    started: std::time::Instant,
    /// 누르고 있는 수식키 플래그 — 합성 이벤트에는 자동으로 붙지 않는다.
    held: Mutex<u64>,
}

struct Screen {
    /// 점 단위 영역.
    points: CGRect,
    /// 점 → 픽셀 배율.
    scale: f64,
}

fn screen() -> Result<Screen, DesktopError> {
    // SAFETY: 인자가 없거나 방금 얻은 화면 번호만 넘긴다. mode 는 null 검사 뒤에 쓰고 놓는다.
    unsafe {
        let id = CGMainDisplayID();
        let points = CGDisplayBounds(id);
        if points.size.width <= 0.0 || points.size.height <= 0.0 {
            return Err(DesktopError::CaptureUnavailable("no display".into()));
        }
        let mode = CGDisplayCopyDisplayMode(id);
        let mut scale = 1.0;
        if !mode.is_null() {
            scale = (CGDisplayModeGetPixelWidth(mode) as f64 / points.size.width).max(1.0);
            CGDisplayModeRelease(mode);
        }
        Ok(Screen { points, scale })
    }
}

impl Screen {
    fn pixels(&self, r: CGRect) -> Rect {
        let px = |v: f64| (v * self.scale).round() as i32;
        Rect { x: px(r.origin.x), y: px(r.origin.y), width: px(r.size.width), height: px(r.size.height) }
    }

    fn point(&self, p: Point) -> CGPoint {
        CGPoint { x: f64::from(p.x) / self.scale, y: f64::from(p.y) / self.scale }
    }
}

/// 화면에 보이는 일반 창(레이어 0), 앞에서 뒤.
fn window_list(screen: &Screen) -> Vec<(WindowRef, Rect)> {
    const ON_SCREEN_ONLY: u32 = 1;
    const EXCLUDE_DESKTOP: u32 = 16;
    // SAFETY: 배열과 사전은 `list` 가 사는 동안만 읽는다. 값은 null 검사 뒤에 쓴다.
    unsafe {
        let Some(list) = Owned::new(CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0)) else {
            return Vec::new();
        };
        let number = |dict: Ref, key: Ref| -> Option<i64> {
            let value = CFDictionaryGetValue(dict, key);
            let mut out = 0i64;
            // 4 = kCFNumberSInt64Type
            (!value.is_null() && CFNumberGetValue(value, 4, (&mut out as *mut i64).cast()) != 0).then_some(out)
        };
        let string = |dict: Ref, key: Ref| -> String {
            let value = CFDictionaryGetValue(dict, key);
            let mut buffer = [0u8; 1024];
            // 0x08000100 = UTF-8
            if value.is_null() || CFStringGetCString(value, buffer.as_mut_ptr(), buffer.len() as isize, 0x0800_0100) == 0 {
                return String::new();
            }
            let end = buffer.iter().position(|b| *b == 0).unwrap_or(0);
            String::from_utf8_lossy(&buffer[..end]).into_owned()
        };
        (0..CFArrayGetCount(list.0))
            .filter_map(|i| {
                let dict = CFArrayGetValueAtIndex(list.0, i);
                if dict.is_null() || number(dict, kCGWindowLayer) != Some(0) {
                    return None;
                }
                let bounds = CFDictionaryGetValue(dict, kCGWindowBounds);
                let mut rect = CGRect::default();
                if bounds.is_null() || !CGRectMakeWithDictionaryRepresentation(bounds, &mut rect) {
                    return None;
                }
                let window = WindowRef {
                    hwnd: number(dict, kCGWindowNumber)? as isize,
                    pid: u32::try_from(number(dict, kCGWindowOwnerPID)?).ok()?,
                    exe: string(dict, kCGWindowOwnerName),
                    title: string(dict, kCGWindowName),
                };
                Some((window, screen.pixels(rect)))
            })
            .collect()
    }
}

fn contains(r: Rect, p: Point) -> bool {
    p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
}

fn capture_screen() -> Result<Frame, DesktopError> {
    let denied = || {
        DesktopError::CaptureUnavailable(
            "allow Screen Recording for Connect Code in System Settings > Privacy & Security".into(),
        )
    };
    // SAFETY: 이미지와 데이터는 null 검사 뒤에 쓰고 각각 놓는다. 버퍼는 길이를 확인하고 읽는다.
    unsafe {
        if !CGPreflightScreenCaptureAccess() {
            return Err(denied());
        }
        let image = CGDisplayCreateImage(CGMainDisplayID());
        if image.is_null() {
            return Err(denied());
        }
        let (width, height) = (CGImageGetWidth(image), CGImageGetHeight(image));
        let (stride, bits) = (CGImageGetBytesPerRow(image), CGImageGetBitsPerPixel(image));
        let data = Owned::new(CGDataProviderCopyData(CGImageGetDataProvider(image)));
        CGImageRelease(image);
        let data = data.ok_or_else(denied)?;
        let length = usize::try_from(CFDataGetLength(data.0)).unwrap_or(0);
        if bits != 32 || stride < width * 4 || width == 0 || height == 0 || length < stride * (height - 1) + width * 4 {
            return Err(DesktopError::CaptureUnavailable("unsupported screen format".into()));
        }
        let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data.0), length);
        let mut bgra = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            // 화면 이미지는 32비트 little-endian ARGB = 바이트 순서 B G R A.
            for p in bytes[y * stride..y * stride + width * 4].chunks_exact(4) {
                bgra.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        Ok(Frame { width: width as u32, height: height as u32, bgra })
    }
}

fn accessibility() -> Result<(), DesktopError> {
    // SAFETY: 인자 없는 조회.
    if unsafe { AXIsProcessTrusted() } {
        Ok(())
    } else {
        Err(DesktopError::Os("allow Accessibility for Connect Code in System Settings > Privacy & Security".into()))
    }
}

/// 만든 이벤트를 HID 탭에 보내고 놓는다.
fn post(event: Ref) -> Result<(), DesktopError> {
    let event = Owned::new(event).ok_or_else(|| DesktopError::Os("could not create an input event".into()))?;
    // SAFETY: null 이 아닌 이벤트.
    unsafe { CGEventPost(0, event.0) };
    Ok(())
}

fn cursor_points() -> Result<CGPoint, DesktopError> {
    // SAFETY: 만든 이벤트는 `Owned` 가 놓는다.
    unsafe {
        let event = Owned::new(CGEventCreate(std::ptr::null()))
            .ok_or_else(|| DesktopError::Os("could not read the cursor".into()))?;
        Ok(CGEventGetLocation(event.0))
    }
}

fn modifier_flag(vk: u16) -> u64 {
    match vk {
        0x10 => 0x0002_0000,
        0x11 => 0x0004_0000,
        0x12 => 0x0008_0000,
        0x5B => 0x0010_0000,
        _ => 0,
    }
}

impl MacDriver {
    pub fn new(grid: Option<GridSel>) -> Self {
        MacDriver { grid, started: std::time::Instant::now(), held: Mutex::new(0) }
    }

    fn key(&self, vk: u16, down: bool) -> Result<(), DesktopError> {
        accessibility()?;
        let code = common::mac_keycode(vk).ok_or(DesktopError::Unsupported)?;
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let flag = modifier_flag(vk);
        if down {
            *held |= flag;
        } else {
            *held &= !flag;
        }
        if u32::from(vk) == VK_ESCAPE {
            OWN_ESC_AT.store(clock_ms(), Ordering::SeqCst);
        }
        // SAFETY: 만든 이벤트는 null 검사 뒤에 손대고 `post` 가 놓는다.
        unsafe {
            let event = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
            if !event.is_null() {
                CGEventSetFlags(event, *held);
            }
            post(event)
        }
    }

    fn type_units(&self, units: &[u16]) -> Result<(), DesktopError> {
        accessibility()?;
        for down in [true, false] {
            // SAFETY: `units` 는 호출 동안 살아 있고 길이를 함께 넘긴다.
            unsafe {
                let event = CGEventCreateKeyboardEvent(std::ptr::null(), 0, down);
                if !event.is_null() {
                    CGEventKeyboardSetUnicodeString(event, units.len(), units.as_ptr());
                }
                post(event)?;
            }
        }
        Ok(())
    }
}

struct Monitor {
    stopping: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl DesktopDriver for MacDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        let screen = screen()?;
        let rect = screen.pixels(screen.points);
        let dpi = (96.0 * screen.scale) as u32;
        let list = monitors::arrange(&[RawMonitor { rect, primary: true, dpi }]);
        monitors::build_display(&list, rect, self.grid)
    }
    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        common::crop(capture_screen()?, Rect { x: 0, y: 0, width: 0, height: 0 }, region)
    }
    fn cursor(&self) -> Result<Point, DesktopError> {
        let (screen, at) = (screen()?, cursor_points()?);
        Ok(Point { x: (at.x * screen.scale).round() as i32, y: (at.y * screen.scale).round() as i32 })
    }
    fn foreground(&self) -> Option<WindowRef> {
        window_list(&screen().ok()?).into_iter().next().map(|(w, _)| w)
    }
    fn focused_control(&self, window: &WindowRef) -> Option<FocusRef> {
        Some(FocusRef { hwnd: window.hwnd })
    }
    fn window_at(&self, p: Point) -> Option<WindowRef> {
        window_list(&screen().ok()?).into_iter().find(|(_, r)| contains(*r, p)).map(|(w, _)| w)
    }
    fn integrity(&self, window: &WindowRef) -> Integrity {
        common::integrity_of(window.pid)
    }
    fn is_own_window(&self, window: &WindowRef) -> bool {
        common::is_own(window.pid, &window.exe)
    }
    fn own_window_rects(&self) -> Vec<Rect> {
        let Ok(screen) = screen() else { return Vec::new() };
        window_list(&screen).into_iter().filter(|(w, _)| self.is_own_window(w)).map(|(_, r)| r).collect()
    }
    fn input_state(&self) -> InputState {
        // SAFETY: 상태 조회만 한다.
        let keys = (0..128u16).filter(|code| unsafe { CGEventSourceKeyState(HID_STATE, *code) });
        let mut keys: Vec<u8> = keys
            .map(|code| match code {
                53 => VK_ESCAPE as u8,
                56 | 60 => 0x10,
                59 | 62 => 0x11,
                58 | 61 => 0x12,
                54 | 55 => 0x5B,
                _ => 0xE8,
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        // SAFETY: 상태 조회만 한다. 0 왼쪽, 1 오른쪽, 2 가운데.
        let mouse_buttons = (0..3u32).filter(|b| unsafe { CGEventSourceButtonState(HID_STATE, *b) }).fold(0u8, |m, b| m | 1 << b);
        InputState { keys, mouse_buttons }
    }
    fn move_to(&self, p: Point) -> Result<(), DesktopError> {
        accessibility()?;
        let at = screen()?.point(p);
        // SAFETY: 5 = kCGEventMouseMoved.
        post(unsafe { CGEventCreateMouseEvent(std::ptr::null(), 5, at, 0) })
    }
    fn click(&self, button: Button, count: u8) -> Result<(), DesktopError> {
        accessibility()?;
        let at = cursor_points()?;
        let (down, up, number) = match button {
            Button::Left => (1, 2, 0),
            Button::Right => (3, 4, 1),
        };
        for click in 1..=count.max(1) {
            for kind in [down, up] {
                // SAFETY: 만든 이벤트는 null 검사 뒤에 손대고 `post` 가 놓는다.
                unsafe {
                    let event = CGEventCreateMouseEvent(std::ptr::null(), kind, at, number);
                    if !event.is_null() {
                        // 1 = kCGMouseEventClickState — 두 번 누르기로 인식되게.
                        CGEventSetIntegerValueField(event, 1, i64::from(click));
                    }
                    post(event)?;
                }
            }
        }
        Ok(())
    }
    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        accessibility()?;
        let lines = (delta / 120).clamp(-10, 10);
        // SAFETY: 1 = 줄 단위, 세로 휠 하나.
        post(unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 1, 1, lines * 3, 0, 0) })
    }
    fn key_down(&self, key: Key) -> Result<(), DesktopError> {
        self.key(key.vk, true)
    }
    fn key_up(&self, key: Key) -> Result<(), DesktopError> {
        self.key(key.vk, false)
    }
    fn type_char(&self, unit: &TypeUnit) -> Result<(), DesktopError> {
        match unit {
            TypeUnit::Units(units) => self.type_units(units),
            TypeUnit::Enter => self.key(0x0D, true).and_then(|_| self.key(0x0D, false)),
            TypeUnit::Tab => self.key(0x09, true).and_then(|_| self.key(0x09, false)),
        }
    }
    fn open(&self, app: KnownApp) -> Result<OpenResult, DesktopError> {
        let name = match app {
            KnownApp::Calendar => "Calendar",
            KnownApp::Mail => "Mail",
            KnownApp::Calculator => "Calculator",
            KnownApp::Notepad => "TextEdit",
            KnownApp::Files => "Finder",
            KnownApp::Browser => "Safari",
            KnownApp::Settings => "System Settings",
            KnownApp::Music => "Music",
            KnownApp::Camera => "Photo Booth",
            KnownApp::Slack => "Slack",
            KnownApp::Chrome => "Google Chrome",
            KnownApp::Edge => "Microsoft Edge",
            KnownApp::Word => "Microsoft Word",
            KnownApp::Excel => "Microsoft Excel",
            KnownApp::VsCode => "Visual Studio Code",
            KnownApp::WhatsApp => "WhatsApp",
            KnownApp::Teams => "Microsoft Teams",
            KnownApp::Folder(folder) => {
                let name = match folder {
                    Folder::Desktop => "Desktop",
                    Folder::Downloads => "Downloads",
                    Folder::Documents => "Documents",
                    Folder::Pictures => "Pictures",
                    Folder::Videos => "Movies",
                };
                let home = std::env::var("HOME").map_err(|_| DesktopError::Os("HOME is not set".into()))?;
                common::run("open", &[&format!("{home}/{name}")])?;
                return Ok(OpenResult { expect_exe: vec!["Finder".into()] });
            }
        };
        common::run("open", &["-a", name])?;
        Ok(OpenResult { expect_exe: vec![name.into()] })
    }
    /// `Esc` 의 실제 키 상태를 15ms 마다 본다. 다른 키·마우스는 실행기의 상태 확인이 잡는다.
    fn start_input_monitor(&self, bus: Arc<InterruptBus>) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        accessibility()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let thread = std::thread::Builder::new()
            .name("desktop-input-watch".into())
            .spawn(move || {
                let mut was_down = false;
                while !stop.load(Ordering::SeqCst) {
                    // SAFETY: 상태 조회만 한다.
                    let down = unsafe { CGEventSourceKeyState(HID_STATE, ESC_KEYCODE) };
                    let ours = clock_ms().saturating_sub(OWN_ESC_AT.load(Ordering::SeqCst)) < OWN_ESC_GRACE_MS;
                    // 누르고 있는 동안은 계속 알려 "길게 누르기"가 되게 한다.
                    if down || was_down {
                        bus.observe(Input::Key { vk: VK_ESCAPE, down }, ours);
                    }
                    was_down = down;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            })
            .map_err(|e| DesktopError::Os(format!("could not start the input watcher: {e}")))?;
        Ok(Box::new(Monitor { stopping, thread: Some(thread) }))
    }
    fn front_app_window(&self) -> Option<WindowRef> {
        window_list(&screen().ok()?)
            .into_iter()
            .filter(|(_, r)| r.width >= 100 && r.height >= 60)
            .map(|(w, _)| w)
            .find(|w| !self.is_own_window(w))
    }
    fn pause(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}
