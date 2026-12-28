//! Win32 선언과 unsafe 래퍼 — 이 파일 밖에서는 unsafe 를 쓰지 않는다.
//! 스타일은 RUST/desktop/src/close_forward.rs 와 같다(손으로 쓴 extern "system", 새 crate 없음).
#![allow(non_snake_case, clippy::upper_case_acronyms)]
use std::ffi::c_void;

pub type HWND = isize;
pub type HDC = isize;
pub type HGDIOBJ = isize;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [u32; 1],
}

pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;
/// 제어판에서 마우스의 왼쪽·오른쪽 단추를 바꿨는가.
const SM_SWAPBUTTON: i32 = 23;
pub const SM_XVIRTUALSCREEN: i32 = 76;
pub const SM_YVIRTUALSCREEN: i32 = 77;
pub const SM_CXVIRTUALSCREEN: i32 = 78;
pub const SM_CYVIRTUALSCREEN: i32 = 79;
pub const SRCCOPY: u32 = 0x00CC_0020;
pub const CAPTUREBLT: u32 = 0x4000_0000;
pub const DIB_RGB_COLORS: u32 = 0;
pub const BI_RGB: u32 = 0;
/// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
pub const DPI_PMV2: isize = -4;

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(point: *mut POINT) -> i32;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn GetDpiForSystem() -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> HGDIOBJ;
    fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    fn BitBlt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> i32;
    fn GetDIBits(hdc: HDC, bmp: HGDIOBJ, start: u32, lines: u32, bits: *mut c_void, bmi: *mut BITMAPINFO, usage: u32) -> i32;
    fn DeleteObject(obj: HGDIOBJ) -> i32;
    fn DeleteDC(hdc: HDC) -> i32;
}

/// 프로세스당 한 번. 이미 정해져 있으면(매니페스트 등) 실패해도 무시한다 — 캡처·커서·입력은 같은 공간을 본다.
pub fn ensure_dpi_awareness() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: 값만 넘기는 호출이다. 실패(이미 설정됨)는 무시한다.
        unsafe {
            SetProcessDpiAwarenessContext(DPI_PMV2);
        }
    });
}

pub fn metric(index: i32) -> i32 {
    // SAFETY: 인덱스만 넘기는 호출이다.
    unsafe { GetSystemMetrics(index) }
}

pub fn cursor_pos() -> Option<POINT> {
    let mut p = POINT::default();
    // SAFETY: `p` 는 유효한 쓰기 가능 POINT 이다.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some(p)
}

pub fn system_dpi() -> u32 {
    // SAFETY: 인자 없는 호출이다.
    unsafe { GetDpiForSystem() }
}

// 핸들은 Drop 가드로 해제한다 — 중간에 `?` 로 빠져나가도 새지 않는다.
struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: `GetDC(0)` 로 얻은 핸들이다.
        unsafe {
            ReleaseDC(0, self.0);
        }
    }
}

struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        // SAFETY: `CreateCompatibleDC` 로 얻은 핸들이다.
        unsafe {
            DeleteDC(self.0);
        }
    }
}

/// 비트맵과, 메모리 DC 에 끼우기 전의 객체. 지우기 **전에** 되돌려야 `DeleteObject` 가 성공한다.
struct Bitmap {
    bmp: HGDIOBJ,
    dc: HDC,
    previous: HGDIOBJ,
}
impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: 이 DC 에 끼웠던 객체를 되돌린 뒤, 우리가 만든 비트맵을 지운다.
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bmp);
        }
    }
}

/// 화면 DC 에서 (x,y,w,h) 를 BGRA top-down 으로 복사한다.
pub fn blit_screen(x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
    // SAFETY: 두 DC 는 `draw_to_bgra` 가 이 호출 동안 살려 둔다. 원격 데스크톱 최소화·보안 데스크톱에서 여기서 실패한다.
    draw_to_bgra(w, h, |memory, screen| unsafe { BitBlt(memory, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0 }, "BitBlt failed")
}

/// `w`×`h` 비트맵을 만들어 `draw(메모리 DC, 화면 DC)` 로 그리고 위→아래 BGRA 로 읽는다.
fn draw_to_bgra(w: i32, h: i32, draw: impl FnOnce(HDC, HDC) -> bool, failed: &str) -> Result<Vec<u8>, String> {
    if w <= 0 || h <= 0 {
        return Err("capture region is empty".into());
    }
    // SAFETY: 아래 모든 호출은 직전에 얻은 유효한 핸들만 쓰고, 핸들은 Drop 가드가 해제한다.
    unsafe {
        let screen = GetDC(0);
        if screen == 0 {
            return Err("GetDC failed".into());
        }
        let screen = ScreenDc(screen);
        let mem = CreateCompatibleDC(screen.0);
        if mem == 0 {
            return Err("CreateCompatibleDC failed".into());
        }
        let mem = MemDc(mem);
        let bmp = CreateCompatibleBitmap(screen.0, w, h);
        if bmp == 0 {
            return Err("CreateCompatibleBitmap failed".into());
        }
        let previous = SelectObject(mem.0, bmp);
        // 가드는 선언 역순으로 Drop 된다: 비트맵(되돌림+삭제) → 메모리 DC → 화면 DC.
        let bitmap = Bitmap { bmp, dc: mem.0, previous };
        if !draw(mem.0, screen.0) {
            return Err(failed.into());
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            bmiColors: [0],
        };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        // 비트맵은 메모리 DC 에서 빼야 GetDIBits 가 안전하다.
        SelectObject(mem.0, bitmap.previous);
        let lines = GetDIBits(mem.0, bitmap.bmp, 0, h as u32, buf.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        if lines != h {
            return Err(format!("GetDIBits returned {lines} of {h} lines"));
        }
        Ok(buf)
    }
}

// ───────────────────────── P2b: 입력 · 창 · 프로세스 ─────────────────────────

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MOUSEINPUT {
    pub dx: i32,
    pub dy: i32,
    pub mouseData: u32,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KEYBDINPUT {
    pub wVk: u16,
    pub wScan: u16,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union INPUT_UNION {
    pub mi: MOUSEINPUT,
    pub ki: KEYBDINPUT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INPUT {
    pub kind: u32,
    pub u: INPUT_UNION,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct GUITHREADINFO {
    pub cbSize: u32,
    pub flags: u32,
    pub hwndActive: HWND,
    pub hwndFocus: HWND,
    pub hwndCapture: HWND,
    pub hwndMenuOwner: HWND,
    pub hwndMoveSize: HWND,
    pub hwndCaret: HWND,
    pub rcCaret: RECT,
}

pub const INPUT_MOUSE: u32 = 0;
pub const INPUT_KEYBOARD: u32 = 1;
pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
pub const KEYEVENTF_KEYUP: u32 = 0x0002;
pub const KEYEVENTF_UNICODE: u32 = 0x0004;
pub const GA_ROOT: u32 = 2;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
pub const TOKEN_QUERY: u32 = 0x0008;
pub const TOKEN_INTEGRITY_LEVEL: u32 = 25;
pub const SW_SHOWNORMAL: i32 = 1;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
/// 우리가 보낸 입력의 표지 ("CCDC") — 저수준 후크(P4)에서 자기 입력을 구분할 때 쓴다.
pub use crate::desktop::interrupt::CONNECT_INPUT_TAG;
/// `GetTokenInformation` 이 접근 거부된 프로세스 — 우리보다 높은 무결성으로 본다.
pub const INTEGRITY_ASSUMED_HIGHER: u32 = u32::MAX;

#[link(name = "user32")]
extern "system" {
    fn SendInput(count: u32, inputs: *const INPUT, size: i32) -> u32;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn GetForegroundWindow() -> HWND;
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
    fn IsHungAppWindow(hwnd: HWND) -> i32;
    fn PostMessageW(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> i32;
    fn ScreenToClient(hwnd: HWND, point: *mut POINT) -> i32;
    fn GetClassNameW(hwnd: HWND, name: *mut u16, max: i32) -> i32;
    fn EnumChildWindows(parent: HWND, callback: extern "system" fn(HWND, isize) -> i32, lparam: isize) -> i32;
    fn SetForegroundWindow(hwnd: HWND) -> i32;
    fn AllowSetForegroundWindow(process: u32) -> i32;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    fn ShowWindowAsync(hwnd: HWND, cmd: i32) -> i32;
    fn AttachThreadInput(from: u32, to: u32, attach: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    fn GetGUIThreadInfo(thread: u32, info: *mut GUITHREADINFO) -> i32;
    fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    fn WindowFromPoint(p: POINT) -> HWND;
    fn GetAncestor(hwnd: HWND, flags: u32) -> HWND;
    fn MapVirtualKeyW(code: u32, map_type: u32) -> u32;
    fn EnumWindows(callback: extern "system" fn(HWND, isize) -> i32, lparam: isize) -> i32;
    fn IsWindowVisible(hwnd: HWND) -> i32;
    fn IsWindow(hwnd: HWND) -> i32;
    fn IsIconic(hwnd: HWND) -> i32;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    fn GetWindowDisplayAffinity(hwnd: HWND, affinity: *mut u32) -> i32;
    fn GetWindowLongW(hwnd: HWND, index: i32) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(hwnd: HWND, attribute: u32, value: *mut u32, size: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn WaitForSingleObject(h: isize, milliseconds: u32) -> u32;
    fn GetProcessTimes(h: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn QueryFullProcessImageNameW(h: isize, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn GetLastError() -> u32;
    fn GetPackagesByPackageFamily(family: *const u16, count: *mut u32, names: *mut *mut u16, buflen: *mut u32, buf: *mut u16) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
    fn GetTokenInformation(token: isize, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn GetSidSubAuthorityCount(sid: *mut c_void) -> *mut u8;
    fn GetSidSubAuthority(sid: *mut c_void, index: u32) -> *mut u32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(hwnd: HWND, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
}

/// 프로세스·토큰 핸들 — Drop 으로 닫는다.
struct Handle(isize);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `OpenProcess`/`OpenProcessToken` 으로 얻은 핸들이다.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 입력을 보낸다. 보낸 개수가 다르면 오류.
/// 주의: 권한이 더 높은 창으로 가는 입력이 UIPI 로 막히는 경우 `SendInput` 이 그것을 알려 주지 않을 수 있다(반환값이 정상).
/// 그래서 관리자 창은 보내기 **전에** 무결성 수준으로 거부하고(`guard::check_window`), 여기서는 보낸 개수만 본다.
pub fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` 는 유효한 INPUT 배열이고 크기는 구조체 크기다.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(format!("SendInput sent {sent} of {} (the window may run as administrator)", inputs.len()))
    }
}

fn mouse_event(flags: u32, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        kind: INPUT_MOUSE,
        u: INPUT_UNION { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: CONNECT_INPUT_TAG } },
    }
}

/// 가상 데스크톱 기준 절대 좌표(0..=65535)로 커서를 옮긴다.
pub fn mouse_move_abs(ax: i32, ay: i32) -> Result<(), String> {
    send_inputs(&[mouse_event(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, ax, ay, 0)])
}

/// `right` 는 앱이 받을 단추다. `SendInput` 은 물리 단추로 다루므로 좌우를 바꾼 PC 에서는 반대쪽을 보낸다.
fn button_flags(right: bool, swapped: bool) -> (u32, u32) {
    if right != swapped {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    }
}

/// 누름·뗌 쌍을 `count` 번 — 더블클릭 간격이 끊기지 않게 **한 번의** `SendInput` 으로 보낸다.
pub fn mouse_buttons(right: bool, count: u8) -> Result<(), String> {
    let (down, up) = button_flags(right, metric(SM_SWAPBUTTON) != 0);
    let events: Vec<INPUT> = (0..count).flat_map(|_| [mouse_event(down, 0, 0, 0), mouse_event(up, 0, 0, 0)]).collect();
    let result = send_inputs(&events);
    if result.is_err() {
        // 일부만 들어갔다면 누름만 가고 뗌이 빠졌을 수 있다 — 눌린 채 남지 않게 뗌을 한 번 더 보낸다(입력을 다시 보내는 것이 아니다).
        let _ = send_inputs(&[mouse_event(up, 0, 0, 0)]);
    }
    result
}

pub fn mouse_wheel(delta: i32) -> Result<(), String> {
    send_inputs(&[mouse_event(MOUSEEVENTF_WHEEL, 0, 0, delta as u32)])
}

fn key_event(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        kind: INPUT_KEYBOARD,
        u: INPUT_UNION { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: CONNECT_INPUT_TAG } },
    }
}

pub fn key(vk: u16, extended: bool, up: bool) -> Result<(), String> {
    // SAFETY: 값만 넘기는 호출이다. 0 은 "스캔 코드 없음" — 가상 키만으로도 대부분의 앱이 받는다.
    let scan = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
    let flags = (if extended { KEYEVENTF_EXTENDEDKEY } else { 0 }) | (if up { KEYEVENTF_KEYUP } else { 0 });
    send_inputs(&[key_event(vk, scan, flags)])
}

/// 유니코드 코드 유닛 하나를 누르고 뗀다 (키보드 배열과 무관하게 글자가 들어간다).
pub fn unicode_unit(unit: u16) -> Result<(), String> {
    unicode_units(&[unit])
}

/// 글자 하나를 이루는 코드 유닛들(서로게이트 쌍은 둘)을 **한 번의** `SendInput` 으로 보낸다 — 둘째가 실패해 반쪽 글자가 들어가지 않게.
/// 실패하면 누른 채 남은 키가 없도록 뗌을 한 번 더 보낸다(입력을 다시 보내는 것이 아니다).
pub fn unicode_units(units: &[u16]) -> Result<(), String> {
    let result = send_inputs(&unicode_events(units));
    if result.is_err() {
        let releases: Vec<INPUT> = units.iter().map(|u| key_event(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)).collect();
        let _ = send_inputs(&releases);
    }
    result
}

/// 유닛마다 (누름, 뗌) 한 쌍 — 순수 함수라 시험할 수 있다.
fn unicode_events(units: &[u16]) -> Vec<INPUT> {
    units
        .iter()
        .flat_map(|u| [key_event(0, *u, KEYEVENTF_UNICODE), key_event(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)])
        .collect()
}

pub fn async_key_down(vk: i32) -> bool {
    // SAFETY: 값만 넘기는 호출이다.
    unsafe { GetAsyncKeyState(vk) < 0 }
}

/// 창을 맨 위로 — 그 창의 답을 기다리지 않는다. `BringWindowToTop`·`ShowWindow` 는 멈춘 창이 깨어날 때까지 돌아오지 않는다(plan/48 DC-02).
fn raise(hwnd: HWND) {
    const HWND_TOP: HWND = 0;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
    // SAFETY: 값 인자만 쓴다.
    unsafe { SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
}

/// 창을 앞으로 가져온다(P4-2). 대상이나 지금 앞 창이 멈춰 있어도 `WINDOW_CALL_TIMEOUT` 안에 돌아온다.
pub fn activate_window(hwnd: HWND) -> bool {
    use crate::desktop::background::{bounded_window_call, WINDOW_CALL_TIMEOUT};
    bounded_window_call(hwnd, WINDOW_CALL_TIMEOUT, move || activate_now(hwnd)).unwrap_or(false)
}

/// 카드에 답하느라 뒤로 간 대상 창을 되돌린다(호스트가 부른다). 최소화돼 있으면 펴고, 이 프로세스의 창은 건드리지 않는다.
pub fn bring_back(hwnd: HWND) -> bool {
    use crate::desktop::background::{bounded_window_call, WINDOW_CALL_TIMEOUT};
    const SW_RESTORE: i32 = 9;
    // SAFETY: 값 인자만 쓴다.
    if hwnd == 0 || unsafe { IsWindow(hwnd) } == 0 || window_pid(hwnd).1 == current_pid() {
        return false;
    }
    bounded_window_call(hwnd, WINDOW_CALL_TIMEOUT, move || {
        // SAFETY: 값 인자만 쓴다.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindowAsync(hwnd, SW_RESTORE);
            }
        }
        activate_now(hwnd)
    })
    .unwrap_or(false)
}

/// `SetForegroundWindow` 가 거절되면 지금 앞 창의 입력 큐에 잠깐 붙어 다시 시도한다. 부르는 쪽이 시간을 제한한다.
fn activate_now(hwnd: HWND) -> bool {
    // SAFETY: 값 인자만 쓴다(`msg` 는 지역 구조체). 붙인 입력 큐는 같은 블록에서 뗀다.
    unsafe {
        // 작업 스레드에는 메시지 큐가 없다 — 없으면 `AttachThreadInput` 이 실패한다.
        let mut msg = HookMsg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt_x: 0, pt_y: 0 };
        PeekMessageW(&mut msg, 0, 0, 0, 0);
        // 응답 없는 창에는 손대지 않는다(plan/47 D-07). 멈춘 지 몇 초가 안 된 창은 아직 여기에 걸리지 않는다.
        if IsHungAppWindow(hwnd) != 0 {
            return false;
        }
        if SetForegroundWindow(hwnd) == 0 || foreground_root() != Some(hwnd) {
            let front = GetForegroundWindow();
            let other = GetWindowThreadProcessId(front, std::ptr::null_mut());
            let own = GetCurrentThreadId();
            // 멈춘 앞 창의 입력 큐에도 붙지 않는다.
            let attached = other != 0 && other != own && IsHungAppWindow(front) == 0 && AttachThreadInput(own, other, 1) != 0;
            raise(hwnd);
            SetForegroundWindow(hwnd);
            if attached {
                AttachThreadInput(own, other, 0);
            }
        }
    }
    // 창이 실제로 앞에 오기까지 잠깐 기다린다.
    for _ in 0..10 {
        if foreground_root() == Some(hwnd) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    false
}

// ── 백그라운드 모드(P4-8) ──

/// 살아 있는 프로세스의 생성 시각(FILETIME). PID 재사용을 거르는 신원이다.
pub fn process_start(pid: u32) -> Option<u64> {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 0x102;
    // SAFETY: 핸들은 가드가 닫고, 네 시각 칸은 지역 값이다.
    unsafe {
        let handle = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid));
        if handle.0 == 0 || WaitForSingleObject(handle.0, 0) != WAIT_TIMEOUT {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
        (GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) != 0 && created != 0).then_some(created)
    }
}

pub fn class_name(hwnd: HWND) -> String {
    let mut name = [0u16; 128];
    // SAFETY: 길이를 함께 넘긴 지역 버퍼.
    let length = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

extern "system" fn collect_child(hwnd: HWND, lparam: isize) -> i32 {
    // SAFETY: `lparam` 은 `child_windows` 의 살아 있는 벡터다.
    let out = unsafe { &mut *(lparam as *mut Vec<HWND>) };
    out.push(hwnd);
    i32::from(out.len() < 256)
}

pub fn child_windows(hwnd: HWND) -> Vec<HWND> {
    let mut out: Vec<HWND> = Vec::new();
    // SAFETY: 콜백은 `out` 만 쓰고 호출이 끝나기 전에 끝난다.
    unsafe { EnumChildWindows(hwnd, collect_child, &mut out as *mut Vec<HWND> as isize) };
    out
}

pub fn window_from_point(x: i32, y: i32) -> Option<HWND> {
    // SAFETY: 값만 넘긴다.
    let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
    (hwnd != 0).then_some(hwnd)
}

pub fn root_of(hwnd: HWND) -> HWND {
    // SAFETY: 창 핸들 값만 넘긴다. 없는 창이면 0 이 온다.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

/// 스레드의 키 입력 후보: 포커스 → 캐럿 → 활성 창.
pub fn thread_windows(thread: u32) -> [HWND; 3] {
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: cbSize 를 채운 지역 구조체.
    if unsafe { GetGUIThreadInfo(thread, &mut info) } == 0 {
        return [0; 3];
    }
    [info.hwndFocus, info.hwndCaret, info.hwndActive]
}

pub fn window_style(hwnd: HWND, index: i32) -> u32 {
    // SAFETY: 값만 넘긴다.
    unsafe { GetWindowLongW(hwnd, index) as u32 }
}

pub fn scan_code(vk: u16) -> u32 {
    // SAFETY: 값만 넘긴다.
    unsafe { MapVirtualKeyW(vk as u32, 0) }
}

pub fn post(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: 값만 넘긴다. 없는 창이면 실패한다.
    if unsafe { PostMessageW(hwnd, message, wparam, lparam) } == 0 {
        Err("PostMessageW failed".into())
    } else {
        Ok(())
    }
}

/// 화면 좌표를 그 창의 클라이언트 좌표로 바꿔 보낸다.
pub fn post_at_client(hwnd: HWND, message: u32, wparam: usize, x: i32, y: i32) -> Result<(), String> {
    let mut point = POINT { x, y };
    // SAFETY: 지역 좌표의 쓰기 가능한 주소.
    if unsafe { ScreenToClient(hwnd, &mut point) } == 0 {
        return Err("ScreenToClient failed".into());
    }
    post(hwnd, message, wparam, crate::desktop::background::point_lparam(point.x, point.y))
}

/// 창 하나를 가려져 있어도 그려 BGRA 로 — 다른 창의 픽셀은 섞이지 않는다.
pub fn print_window(hwnd: HWND, w: i32, h: i32) -> Result<Vec<u8>, String> {
    const PW_RENDERFULLCONTENT: u32 = 2;
    // SAFETY: 창 핸들 값만 넘긴다.
    if unsafe { IsHungAppWindow(hwnd) } != 0 {
        return Err("the target window is not responding".into());
    }
    // SAFETY: `draw_to_bgra` 가 넘기는 메모리 DC 는 이 호출 동안 유효하다.
    draw_to_bgra(w, h, |memory, _| unsafe { PrintWindow(hwnd, memory, PW_RENDERFULLCONTENT) != 0 }, "PrintWindow failed")
}

pub fn foreground_root() -> Option<HWND> {
    // SAFETY: 인자 없는 호출 / 직전에 얻은 창 핸들.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        Some(if root == 0 { hwnd } else { root })
    }
}

/// (창을 만든 스레드, 프로세스) id.
pub fn window_pid(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0u32;
    // SAFETY: `pid` 는 유효한 쓰기 가능 u32 이다.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (thread, pid)
}

pub fn focus_of(thread: u32) -> Option<HWND> {
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` 의 cbSize 를 채웠고 쓰기 가능하다.
    let ok = unsafe { GetGUIThreadInfo(thread, &mut info) } != 0;
    (ok && info.hwndFocus != 0).then_some(info.hwndFocus)
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: 버퍼 길이를 함께 넘긴다.
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

pub fn root_window_at(x: i32, y: i32) -> Option<HWND> {
    // SAFETY: 값만 넘기는 호출이다.
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd == 0 {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        Some(if root == 0 { hwnd } else { root })
    }
}

/// 실행 파일 **이름만**(전체 경로는 사용자 폴더를 드러내므로 돌려주지 않는다).
pub fn process_exe_name(pid: u32) -> Option<String> {
    // SAFETY: 아래 호출은 직전에 얻은 핸들과 길이를 함께 넘긴 버퍼만 쓴다. 핸들은 가드가 닫는다.
    unsafe {
        let handle = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
        if handle.0 == 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        if QueryFullProcessImageNameW(handle.0, 0, buf.as_mut_ptr(), &mut size) == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        full.rsplit(['\\', '/']).next().map(str::to_string).filter(|n| !n.is_empty())
    }
}

fn integrity_of_process(process: isize) -> Option<u32> {
    // SAFETY: 토큰 핸들은 가드가 닫고, 정보 버퍼는 필요한 길이만큼 만든 뒤 그 안에서만 읽는다.
    unsafe {
        let mut token = 0isize;
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            // 질의가 거부되는 프로세스는 보통 우리보다 높은 권한이다.
            return (GetLastError() == ERROR_ACCESS_DENIED).then_some(INTEGRITY_ASSUMED_HIGHER);
        }
        let token = Handle(token);
        let mut needed = 0u32;
        GetTokenInformation(token.0, TOKEN_INTEGRITY_LEVEL, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(token.0, TOKEN_INTEGRITY_LEVEL, buf.as_mut_ptr().cast(), needed, &mut needed) == 0 {
            return None;
        }
        // TOKEN_MANDATORY_LABEL: 첫 필드가 SID 포인터다.
        let sid = std::ptr::read_unaligned(buf.as_ptr().cast::<*mut c_void>());
        if sid.is_null() {
            return None;
        }
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, count as u32 - 1))
    }
}

/// 무결성 수준(RID). 프로세스를 열 수 없으면 `None`.
pub fn process_integrity(pid: u32) -> Option<u32> {
    // SAFETY: 핸들은 가드가 닫는다.
    unsafe {
        let handle = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
        if handle.0 == 0 {
            return None;
        }
        integrity_of_process(handle.0)
    }
}

pub fn own_integrity() -> u32 {
    // SAFETY: 가짜 핸들(-1)은 닫지 않는다.
    integrity_of_process(unsafe { GetCurrentProcess() }).unwrap_or(0x2000)
}

pub fn current_pid() -> u32 {
    // SAFETY: 인자 없는 호출이다.
    unsafe { GetCurrentProcessId() }
}

/// `process` 가 여는 창이 앞으로 나와도 되게 한다. 이 프로세스에 그럴 권리가 없으면 아무 일도 없다.
pub fn allow_foreground(process: u32) {
    // SAFETY: 값 하나를 넘길 뿐이다.
    unsafe { AllowSetForegroundWindow(process) };
}

/// `ShellExecuteW(open)` — 반환값 ≤ 32 이면 실패.
pub fn shell_open(file: &str, params: Option<&str>) -> Result<(), String> {
    let (op, file, params) = (wide("open"), wide(file), params.map(wide));
    // SAFETY: 문자열은 NUL 로 끝나고 호출이 끝날 때까지 살아 있다.
    let code = unsafe {
        ShellExecuteW(0, op.as_ptr(), file.as_ptr(), params.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()), std::ptr::null(), SW_SHOWNORMAL)
    };
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute failed ({code})"))
    }
}

/// 스토어 앱이 설치되어 있는가 — 패키지 패밀리 이름으로 본다.
pub fn package_installed(family: &str) -> bool {
    let family = wide(family);
    let (mut count, mut buflen) = (0u32, 0u32);
    // SAFETY: 크기만 묻는 호출이다(버퍼 NULL).
    let code = unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, std::ptr::null_mut(), &mut buflen, std::ptr::null_mut()) };
    code == ERROR_INSUFFICIENT_BUFFER && count > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_reach_the_app_as_asked_on_a_pc_with_swapped_buttons() {
        assert_eq!(button_flags(false, false).0, MOUSEEVENTF_LEFTDOWN);
        assert_eq!(button_flags(true, false).0, MOUSEEVENTF_RIGHTDOWN);
        assert_eq!(button_flags(false, true).0, MOUSEEVENTF_RIGHTDOWN);
        assert_eq!(button_flags(true, true).0, MOUSEEVENTF_LEFTDOWN);
        for swapped in [false, true] {
            let (down, up) = button_flags(false, swapped);
            assert_eq!(up, down << 1, "누른 단추를 뗀다");
        }
    }

    #[test]
    fn a_surrogate_pair_goes_out_as_one_batch_of_press_release_pairs() {
        // 😀 = D83D DE00 — 둘이 한 번에 나가야 반쪽 글자가 들어가지 않는다.
        let events = unicode_events(&[0xD83D, 0xDE00]);
        assert_eq!(events.len(), 4);
        // SAFETY: `unicode_events` 는 키보드 입력만 만든다.
        let flags: Vec<u32> = events.iter().map(|e| unsafe { e.u.ki.dwFlags }).collect();
        assert_eq!(flags, vec![KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP]);
        let scans: Vec<u16> = events.iter().map(|e| unsafe { e.u.ki.wScan }).collect();
        assert_eq!(scans, vec![0xD83D, 0xD83D, 0xDE00, 0xDE00]);
    }

    /// 화면 밖의 10×10 창을 만들고 `hang` 동안 메시지를 받지 않는 스레드 — 활성화하지 않아 사용자의 창을 건드리지 않는다.
    fn window_that_stops_answering(hang: std::time::Duration) -> (HWND, std::thread::JoinHandle<()>) {
        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: isize, module: isize, param: *const c_void) -> HWND;
            fn DestroyWindow(hwnd: HWND) -> i32;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            const WS_POPUP: u32 = 0x8000_0000;
            const WS_VISIBLE: u32 = 0x1000_0000;
            const WS_EX_TOOLWINDOW_NOACTIVATE: u32 = 0x0800_0080;
            // SAFETY: 이 스레드가 만들고 이 스레드가 없앤다. 문자열은 호출 동안 살아 있다.
            unsafe {
                let class = wide("STATIC");
                let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW_NOACTIVATE, class.as_ptr(), std::ptr::null(), WS_POPUP | WS_VISIBLE, -30_000, -30_000, 10, 10, 0, 0, 0, std::ptr::null());
                let _ = tx.send(hwnd);
                std::thread::sleep(hang);
                DestroyWindow(hwnd);
            }
        });
        (rx.recv().unwrap_or(0), thread)
    }

    /// plan/48 DC-01·DC-02: 막 멈춘 창(`IsHungAppWindow` 가 아직 0)을 올려도 그 창이 깨어날 때까지 기다리지 않는다.
    #[test]
    fn raising_a_window_that_stopped_answering_returns_at_once() {
        let (hwnd, thread) = window_that_stops_answering(std::time::Duration::from_secs(4));
        if hwnd == 0 {
            eprintln!("SKIPPED raising_a_window_that_stopped_answering_returns_at_once: no window station");
            return;
        }
        let began = std::time::Instant::now();
        // SAFETY: 값 인자만 쓴다.
        assert_eq!(unsafe { IsHungAppWindow(hwnd) }, 0, "막 멈춘 창은 아직 응답 없음으로 치지 않는다");
        raise(hwnd);
        const SW_SHOWNOACTIVATE: i32 = 4;
        // SAFETY: 값 인자만 쓴다.
        unsafe { ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE) };
        assert!(began.elapsed() < std::time::Duration::from_secs(1), "{:?}", began.elapsed());
        thread.join().unwrap();
    }

    #[test]
    fn a_missing_window_or_one_of_ours_is_not_brought_back() {
        assert!(!bring_back(0));
        let (hwnd, thread) = window_that_stops_answering(std::time::Duration::from_millis(100));
        assert!(!bring_back(hwnd), "이 프로세스의 창은 건드리지 않는다");
        thread.join().unwrap();
    }

    #[test]
    fn struct_sizes_match_win32() {
        assert_eq!(std::mem::size_of::<BITMAPINFOHEADER>(), 40);
        assert_eq!(std::mem::size_of::<POINT>(), 8);
    }

    #[test]
    fn input_struct_sizes_match_win32() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<INPUT>(), 40);
            assert_eq!(std::mem::size_of::<GUITHREADINFO>(), 72);
        }
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(std::mem::size_of::<INPUT>(), 28);
        }
    }

    #[test]
    fn own_integrity_is_known() {
        assert!(own_integrity() >= 0x1000, "{:#x}", own_integrity());
    }

    #[test]
    fn exe_name_has_no_directory() {
        let name = process_exe_name(current_pid()).expect("own process name");
        assert!(!name.contains('\\') && !name.contains('/'), "{name}");
        assert!(name.to_lowercase().ends_with(".exe"), "{name}");
    }

    #[test]
    fn a_missing_process_has_no_name_or_integrity() {
        assert!(process_exe_name(0xFFFF_FFF0).is_none());
        assert!(process_integrity(0xFFFF_FFF0).is_none());
    }

    #[test]
    fn an_unknown_package_is_not_installed() {
        assert!(!package_installed("Connect.NoSuchPackage_0000000000000"));
    }

    #[test]
    fn monitor_list_has_a_primary_and_fits_the_virtual_desktop() {
        ensure_dpi_awareness();
        let monitors = list_monitors();
        if monitors.is_empty() {
            eprintln!("SKIPPED monitor_list_has_a_primary_and_fits_the_virtual_desktop: no display in this session");
            return;
        }
        assert_eq!(monitors.iter().filter(|m| m.primary).count(), 1, "{monitors:?}");
        let (vx, vy) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
        let (vw, vh) = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
        for m in &monitors {
            assert!(m.x >= vx && m.y >= vy && m.x + m.width <= vx + vw && m.y + m.height <= vy + vh, "{m:?}");
            assert!(m.dpi >= 48, "{m:?}");
        }
        let primary = monitors.iter().find(|m| m.primary).unwrap();
        assert_eq!((primary.width, primary.height), (metric(SM_CXSCREEN), metric(SM_CYSCREEN)));
    }

    #[test]
    fn metrics_are_positive() {
        ensure_dpi_awareness();
        if metric(SM_CXSCREEN) <= 0 {
            // 화면이 없는 세션(서비스 등) — 건너뛴 사실을 남긴다.
            eprintln!("SKIPPED metrics_are_positive: no display in this session");
            return;
        }
        assert!(metric(SM_CYSCREEN) > 0);
        assert!(system_dpi() >= 96 || system_dpi() > 0);
    }

    #[test]
    fn blit_small_region_returns_expected_length() {
        ensure_dpi_awareness();
        if metric(SM_CXSCREEN) <= 0 {
            eprintln!("SKIPPED blit_small_region_returns_expected_length: no display in this session");
            return;
        }
        match blit_screen(0, 0, 4, 4) {
            Ok(buf) => assert_eq!(buf.len(), 64),
            // 잠금 화면·보안 데스크톱에서는 실패할 수 있다 — 오류 문구가 있으면 충분하다.
            Err(e) => eprintln!("SKIPPED blit_small_region_returns_expected_length: {e}"),
        }
    }

    #[test]
    fn empty_region_is_an_error() {
        assert!(blit_screen(0, 0, 0, 10).is_err());
        assert!(blit_screen(0, 0, 10, -1).is_err());
    }
}

/// 보이는 최상위 창 하나 — 가림 처리에 쓴다.
#[derive(Debug, Clone, Copy)]
pub struct TopWindow {
    pub hwnd: HWND,
    pub pid: u32,
    /// (x, y, width, height)
    pub rect: (i32, i32, i32, i32),
    /// `GetWindowDisplayAffinity` — 0 이면 캡처에 그대로 찍힌다.
    pub affinity: u32,
    /// 다른 가상 데스크톱·숨겨진 UWP 창 등 — 켜져 있어도 화면에는 나오지 않는다(`DWMWA_CLOAKED`).
    pub cloaked: bool,
    /// `GWL_EXSTYLE` — `WS_EX_TRANSPARENT`(0x20)이면 마우스·그림이 뒤로 통과하는 덧씌움 창이다.
    pub ex_style: u32,
}

extern "system" fn collect_top_window(hwnd: HWND, lparam: isize) -> i32 {
    // SAFETY: `lparam` 은 `top_level_windows` 가 넘긴 `Vec<TopWindow>` 의 가변 포인터이고, `EnumWindows` 가 끝날 때까지 살아 있다.
    let out = unsafe { &mut *(lparam as *mut Vec<TopWindow>) };
    // SAFETY: 아래 호출은 열거 중인 유효한 창 핸들과 쓰기 가능한 지역 값만 쓴다.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        let mut affinity = 0u32;
        if GetWindowDisplayAffinity(hwnd, &mut affinity) == 0 {
            affinity = 0;
        }
        let (_, pid) = window_pid(hwnd);
        const GWL_EXSTYLE: i32 = -20;
        const DWMWA_CLOAKED: u32 = 14;
        let mut cloak = 0u32;
        let cloaked = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloak, 4) == 0 && cloak != 0;
        out.push(TopWindow {
            hwnd,
            pid,
            rect: (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top),
            affinity,
            cloaked,
            ex_style: GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
        });
    }
    1
}

// ── 모니터 열거 (plan_skydive P4-5) ──

#[repr(C)]
struct MONITORINFO {
    cbSize: u32,
    rcMonitor: RECT,
    rcWork: RECT,
    dwFlags: u32,
}

const MONITORINFOF_PRIMARY: u32 = 1;
/// `MDT_EFFECTIVE_DPI`
const MDT_EFFECTIVE_DPI: i32 = 0;
/// 한 번에 다루는 모니터 수 상한.
pub const MAX_MONITORS: usize = 8;

type MonitorEnumProc = unsafe extern "system" fn(hmon: isize, hdc: HDC, rect: *mut RECT, data: isize) -> i32;

#[link(name = "user32")]
extern "system" {
    fn EnumDisplayMonitors(hdc: HDC, clip: *const RECT, proc_: MonitorEnumProc, data: isize) -> i32;
    fn GetMonitorInfoW(hmon: isize, info: *mut MONITORINFO) -> i32;
}

#[link(name = "shcore")]
extern "system" {
    fn GetDpiForMonitor(hmon: isize, kind: i32, dpi_x: *mut u32, dpi_y: *mut u32) -> i32;
}

/// 운영체제가 알려 준 모니터 하나 — 가상 데스크톱 물리 픽셀.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawMonitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    /// 실효 DPI. 읽지 못하면 시스템 DPI.
    pub dpi: u32,
}

unsafe extern "system" fn collect_monitor(hmon: isize, _hdc: HDC, _rect: *mut RECT, data: isize) -> i32 {
    // SAFETY: `data` 는 `list_monitors` 가 넘긴 살아 있는 `Vec<RawMonitor>` 다.
    let out = &mut *(data as *mut Vec<RawMonitor>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        rcWork: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        dwFlags: 0,
    };
    if GetMonitorInfoW(hmon, &mut info) == 0 {
        return 1;
    }
    let (mut dx, mut dy) = (0u32, 0u32);
    let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 { dx } else { GetDpiForSystem() };
    let r = info.rcMonitor;
    out.push(RawMonitor {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
        primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        dpi,
    });
    // 상한을 넘으면 더 모으지 않는다.
    i32::from(out.len() < MAX_MONITORS * 2)
}

/// 연결된 모니터 목록 — 순서는 운영체제가 준 그대로다(번호는 위쪽 `arrange` 가 정한다).
pub fn list_monitors() -> Vec<RawMonitor> {
    let mut out: Vec<RawMonitor> = Vec::new();
    // SAFETY: 콜백은 `out` 만 쓰고 `EnumDisplayMonitors` 가 반환하기 전에 끝난다.
    unsafe {
        EnumDisplayMonitors(0, std::ptr::null(), collect_monitor, &mut out as *mut Vec<RawMonitor> as isize);
    }
    out.retain(|m| m.width > 0 && m.height > 0);
    out
}

/// 보이고 최소화되지 않은 최상위 창들 — 위(앞)에서 아래(뒤) 순서(`EnumWindows`).
pub fn top_level_windows() -> Vec<TopWindow> {
    let mut out: Vec<TopWindow> = Vec::new();
    // SAFETY: 콜백은 `out` 만 쓰고 `EnumWindows` 가 반환하기 전에 끝난다.
    unsafe {
        EnumWindows(collect_top_window, &mut out as *mut Vec<TopWindow> as isize);
    }
    out
}

// ── P4-4: 저수준 키보드·마우스 훅 (긴급 중단 감시) ─────────────────────────────────

#[repr(C)]
struct HookMsg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[repr(C)]
struct KbdHook {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
struct MouseHook {
    x: i32,
    y: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32, proc_: HookProc, module: isize, thread: u32) -> isize;
    fn UnhookWindowsHookEx(hook: isize) -> i32;
    fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(msg: *mut HookMsg, hwnd: isize, min: u32, max: u32) -> i32;
    fn PeekMessageW(msg: *mut HookMsg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetModuleHandleW(name: *const u16) -> isize;
}

const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const WM_QUIT: u32 = 0x0012;

/// 훅이 본 입력 하나 — 값과 태그 여부.
pub enum HookInput {
    Key { vk: u32, down: bool },
    Button,
    Wheel,
    Move { x: i32, y: i32 },
}

type HookSink = std::sync::Arc<dyn Fn(HookInput, bool) + Send + Sync>;

/// 훅 콜백이 넘길 곳 — 감시 스레드는 한 번에 하나만 돈다(`run_input_hooks` 가 지킨다).
static HOOK_SINK: std::sync::Mutex<Option<(u64, HookSink)>> = std::sync::Mutex::new(None);

fn hook_sink() -> Option<HookSink> {
    HOOK_SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, sink)| sink.clone())
}

unsafe extern "system" fn input_keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    // WM_KEYDOWN/WM_SYSKEYDOWN, WM_KEYUP/WM_SYSKEYUP
    let down = matches!(wparam, 0x0100 | 0x0104);
    if code >= 0 && lparam != 0 && (down || matches!(wparam, 0x0101 | 0x0105)) {
        // SAFETY: `code >= 0` 이면 `lparam` 은 시스템이 넘긴 유효한 `KBDLLHOOKSTRUCT` 를 가리킨다.
        let info = &*(lparam as *const KbdHook);
        if let Some(sink) = hook_sink() {
            sink(HookInput::Key { vk: info.vk_code, down }, info.extra_info == CONNECT_INPUT_TAG);
        }
    }
    // 키는 절대 삼키지 않는다.
    CallNextHookEx(0, code, wparam, lparam)
}

unsafe extern "system" fn input_mouse_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 && lparam != 0 {
        // SAFETY: `code >= 0` 이면 `lparam` 은 시스템이 넘긴 유효한 `MSLLHOOKSTRUCT` 를 가리킨다.
        let info = &*(lparam as *const MouseHook);
        let input = match wparam {
            0x0200 => Some(HookInput::Move { x: info.x, y: info.y }),
            // L·R·M·X 버튼 누름
            0x0201 | 0x0204 | 0x0207 | 0x020B => Some(HookInput::Button),
            0x020A | 0x020E => Some(HookInput::Wheel),
            _ => None,
        };
        if let (Some(input), Some(sink)) = (input, hook_sink()) {
            sink(input, info.extra_info == CONNECT_INPUT_TAG);
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

/// 감시 스레드 본체 — 두 훅을 걸고 메시지 루프를 돈다. `ready` 로 스레드 id(실패하면 `None`)를 알린다.
/// 메시지 루프가 오류로 끝나면 `lost` 를 부른다.
pub fn run_input_hooks(token: u64, sink: HookSink, lost: impl FnOnce(), ready: std::sync::mpsc::Sender<Option<u32>>) {
    // SAFETY: 이 스레드가 두 훅과 메시지 큐를 소유한다. 콜백은 위의 두 함수이고 모듈 핸들은 현재 모듈이다.
    unsafe {
        let mut msg = HookMsg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt_x: 0, pt_y: 0 };
        // 메시지 큐를 먼저 만든다(`PostThreadMessageW` 가 닿도록).
        PeekMessageW(&mut msg, 0, 0, 0, 0);
        let module = GetModuleHandleW(std::ptr::null());
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, input_keyboard_proc, module, 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, input_mouse_proc, module, 0);
        let unhook = || {
            if keyboard != 0 {
                UnhookWindowsHookEx(keyboard);
            }
            if mouse != 0 {
                UnhookWindowsHookEx(mouse);
            }
        };
        if keyboard == 0 || mouse == 0 {
            unhook();
            let _ = ready.send(None);
            return;
        }
        *HOOK_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some((token, sink));
        let failed = if ready.send(Some(GetCurrentThreadId())).is_ok() {
            loop {
                match GetMessageW(&mut msg, 0, 0, 0) {
                    0 => break false,
                    // 오류에서 다시 돌지 않는다 — 볼 수 없게 됐다고 알린다.
                    -1 => break true,
                    _ => {}
                }
            }
        } else {
            false
        };
        unhook();
        let mut slot = HOOK_SINK.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(owner, _)| *owner == token) {
            *slot = None;
        }
        drop(slot);
        if failed {
            lost();
        }
    }
}

/// 감시 스레드의 메시지 루프를 끝낸다.
pub fn quit_input_hooks(thread_id: u32) {
    // SAFETY: 값 인자뿐이다. 이미 끝난 스레드면 실패하고 아무 일도 없다.
    unsafe {
        PostThreadMessageW(thread_id, WM_QUIT, 0, 0);
    }
}
