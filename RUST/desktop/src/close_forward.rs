//! 이벤트 루프의 내부 창으로 간 종료 신호를 본 창으로 넘긴다 (BUG-611).
//!
//! tao 의 `Tao Thread Event Target` 창은 보이는 최상위 창이라, `taskkill` 이나 .NET
//! `CloseMainWindow` 같은 바깥 도구가 `WM_CLOSE` 를 보낼 수 있다. 기본 처리는 그 창을
//! 없애 앱이 끝나지 못하게 만든다. 한글 입력기가 있는 PC 에서는 .NET 이 입력 표시 창
//! (`UAC_InputIndicatorOverlayWnd`)을 본 창으로 고르기도 한다 (BUG-803).
//!
//! `hook` 하나로는 `UAC_InputIndicatorOverlayWnd` 를 못 막는다 — 그 창은 본 창과 **다른
//! 스레드**에서 만들어지고, tao 의 메시지 훅은 자기 스레드의 `GetMessage` 큐만 본다.
//! 다른 스레드로 `PostMessageW` 된 `WM_CLOSE` 는 그 훅에 닿지 않는다(2026-11-30 15차 QA
//! BUG-001 — 한국어 IME 환경에서 `.NET Process.CloseMainWindow()` 가 6초 타임아웃).
//! 그래서 `spawn_ime_overlay_guard` 는 메시지를 가로채는 대신 후보에서 **원천적으로
//! 뺀다**: `.NET` 의 `IsMainWindow` 판정은 `GetWindow(hwnd, GW_OWNER) == 0`(소유자 없음)
//! 을 요구하므로, 이 창에 본 창을 소유자로 지정(`GWLP_HWNDPARENT`)하면 더 이상 후보가
//! 아니게 되어 `EnumWindows` 가 자연히 진짜 보이는 "Connect Code" 창을 고른다.
//! `SetWindowLongPtrW` 는 메시지 큐를 쓰지 않는 직접 호출이라 다른 스레드의 창에도
//! 안전하다(같은 프로세스 소유 창이라 권한 문제도 없다).
//!
//! **12차 QA(2026-12-01) `BUG-003`에서도 재현**: 특정 클래스 이름(`UAC_InputIndicatorOverlayWnd`)
//! 하나만 쫓는 방식은 두 가지로 깨질 수 있다 — ① 그 창이 폴링 주기(이전 500ms) 사이에
//! 새로 생겨나 바로 `CloseMainWindow` 대상이 되는 타이밍, ② Windows 빌드/구성에 따라 실제
//! 클래스 이름이 미묘하게 다른 경우. 이 프로세스가 만드는 진짜 메인 창은 `tao`
//! `WindowBuilder` 로 만든 단 하나뿐이므로(설정·프로필 등은 모두 같은 창 안의 웹뷰 패널이다),
//! 클래스 이름을 추측하는 대신 **"본 창이 아닌, 같은 프로세스의 소유자 없는 최상위 창은
//! 전부 후보에서 뺀다"** 로 넓혔다 — 어떤 이름의 보조 창이 생기든 본 창만 유일한 후보로
//! 남는다. 폴링 주기도 500ms → 50ms 로 좁혀 타이밍 창을 더 줄였다.

use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WM_CLOSE: u32 = 0x0010;
/// 바깥 도구가 본 창 대신 고를 수 있는 이 프로세스의 보조 창. 목록에 없는 창(대화 상자 등)의
/// 종료 신호는 그 창의 것이다.
const STRAY_CLASSES: [&str; 2] = ["Tao Thread Event Target", "UAC_InputIndicatorOverlayWnd"];
/// 시험에서만 쓴다 — 실제 가드(`disown_if_stray_top_level`)는 12차 QA `BUG-003` 이후
/// 클래스 이름을 더는 보지 않지만, `STRAY_CLASSES` 와 같은 창을 가리키는지 확인하는
/// 시험에는 여전히 이 이름이 필요하다.
#[cfg(test)]
const IME_OVERLAY_CLASS: &str = "UAC_InputIndicatorOverlayWnd";
const GW_OWNER: u32 = 4;
const GWLP_HWNDPARENT: i32 = -8;

/// Win32 `MSG` 의 앞 두 칸.
#[repr(C)]
struct MsgHead {
    hwnd: isize,
    message: u32,
}

#[link(name = "user32")]
extern "system" {
    fn GetClassNameW(hwnd: isize, name: *mut u16, capacity: i32) -> i32;
    fn PostMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    fn EnumWindows(callback: extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn GetWindow(hwnd: isize, cmd: u32) -> isize;
    fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

fn class_name_of(hwnd: isize) -> String {
    let mut name = [0u16; 64];
    // SAFETY: 길이를 함께 넘긴 지역 버퍼.
    let length = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

/// 본 창으로 넘겨야 하는 종료 신호인가.
fn is_stray_close(message: u32, target: isize, main: isize, target_class: &str) -> bool {
    message == WM_CLOSE && main != 0 && target != main && STRAY_CLASSES.contains(&target_class)
}

/// tao 메시지 훅 — `true` 면 이 메시지는 처리된 것이다.
pub fn hook(main_window: Arc<Mutex<isize>>) -> impl FnMut(*const c_void) -> bool + 'static {
    move |message| {
        // SAFETY: tao 는 훅에 자신이 방금 꺼낸 `MSG` 의 주소를 넘긴다.
        let head = unsafe { &*(message as *const MsgHead) };
        if head.message != WM_CLOSE {
            return false;
        }
        let main = *main_window.lock().unwrap_or_else(|e| e.into_inner());
        let class = class_name_of(head.hwnd);
        if !is_stray_close(head.message, head.hwnd, main, &class) {
            return false;
        }
        // SAFETY: 본 창 핸들에 메시지를 넣는 것뿐이다. 이미 닫힌 창이면 실패하고 끝난다.
        unsafe { PostMessageW(main, WM_CLOSE, 0, 0) };
        true
    }
}

/// `lparam` 에 실어 온 본 창 핸들을 소유자로 지정해, 이 창을 `.NET` 의 `MainWindowHandle`
/// 후보에서 뺀다. 본 창 자신이거나 다른 프로세스의 창이면 손대지 않는다.
///
/// 12차 QA `BUG-003`: 예전에는 여기서 클래스 이름이 `IME_OVERLAY_CLASS` 와 정확히 같은지도
/// 확인했다 — 그런데 이 프로세스가 `tao` 로 만드는 진짜 메인 창은 (위 모듈 문서대로) 단
/// 하나뿐이라, 클래스 이름을 하나 더 맞혀야 하는 추가 조건은 득보다 실이 크다: Windows
/// 구성에 따라 실제 문자열이 조금 달라지거나 다른 이름의 보조 창이 생기면 그 창은 여전히
/// 후보로 남는다. 그래서 "이름이 뭐든, 본 창이 아니고 같은 프로세스의 소유자 없는 최상위
/// 창이면 전부 뺀다"로 넓혔다 — 결과적으로 본 창만 유일한 후보가 된다.
extern "system" fn disown_if_stray_top_level(hwnd: isize, main: isize) -> i32 {
    // 화면 표시 창(P4-1)은 소유자를 두지 않는다. 닫기 신호가 그리로 가도 앱이 종료한다.
    if hwnd == main || hwnd == crate::mark_overlay::overlay_hwnd() {
        return 1; // 계속 열거한다.
    }
    let mut pid: u32 = 0;
    // SAFETY: 유효한 지역 변수의 주소.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: 인자 없음.
    if pid == 0 || pid != unsafe { GetCurrentProcessId() } {
        return 1;
    }
    // SAFETY: 열거로 받은 핸들에 소유자 속성만 바꾼다 — 같은 프로세스 창이라 안전하다.
    if unsafe { GetWindow(hwnd, GW_OWNER) } != main {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, main) };
    }
    1
}

const SW_SHOWNOACTIVATE: i32 = 4;

/// 한 번의 열거 — 테스트에서 폴링 주기를 기다리지 않고 바로 부를 수 있도록 분리.
///
/// 22차 QA `BUG-003`: 바깥 `.NET` 도구가 `Process.MainWindowHandle == 0`을 보고(`CloseMainWindow()`
/// 가 그래서 실패)했다. 그 판정은 "본 창이 소유자 없이 보이는가" 두 조건뿐이다 — 이 코드베이스
/// 안에서 본 창에 소유자가 생기거나 숨겨지는 경로는 찾지 못했지만(`GWLP_HWNDPARENT`를 본 창
/// 자신에 지정하는 곳은 없다), 원인이 WebView2 내부 재부착 등 코드 밖에 있을 가능성을 배제할
/// 수 없다. 두 Win32 호출 모두 이미 정상이면 비용이 거의 없는 멱등 호출이라, 매 틱마다
/// 전제를 스스로 복구해 둔다 — 근본 원인을 확정하지 못했으므로 "고쳤다"가 아니라 방어선이다.
fn tick(main: isize) {
    if main != 0 {
        // SAFETY: 같은 프로세스가 만든 본 창 핸들에 대한 조회/복구 호출뿐이다.
        if unsafe { GetWindow(main, GW_OWNER) } != 0 {
            unsafe { SetWindowLongPtrW(main, GWLP_HWNDPARENT, 0) };
        }
        if unsafe { IsWindowVisible(main) } == 0 {
            // 백그라운드 가드 스레드에서 동기 `ShowWindow` 를 부르면 UI 스레드가 바쁘거나 종료 중일 때
            // 교착될 수 있으므로 비동기 `ShowWindowAsync` 로 호출한다.
            unsafe { ShowWindowAsync(main, SW_SHOWNOACTIVATE) };
        }
        // SAFETY: 콜백은 같은 프로세스의 창만 건드리고 패닉하지 않는다.
        unsafe { EnumWindows(disown_if_stray_top_level, main) };
    }
}

/// 백그라운드에서 주기적으로 본 창이 아닌 같은 프로세스의 보조 최상위 창(입력기 표시 창 등)
/// 을 찾아 소유자를 본 창으로 지정한다. 그런 창은 입력기가 활성화될 때만 순간적으로
/// 생기므로, 폴링 주기가 길면 "창이 새로 생긴 순간과 바깥 도구가 `CloseMainWindow` 를
/// 부르는 순간"이 겹쳐 경쟁에서 질 수 있다 (12차 QA `BUG-003`, 500ms 주기에서 3/3 재현).
/// `EnumWindows` 한 번은 수십 개 창 기준으로도 1ms 미만이라 50ms 로 좁혀도 비용이 거의
/// 없다 — 그 값으로 타이밍 창을 10분의 1로 줄인다.
pub fn spawn_ime_overlay_guard(main_window: Arc<Mutex<isize>>) {
    std::thread::spawn(move || loop {
        tick(*main_window.lock().unwrap_or_else(|e| e.into_inner()));
        std::thread::sleep(Duration::from_millis(50));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_close_sent_to_a_known_helper_window_is_forwarded() {
        for class in STRAY_CLASSES {
            assert!(is_stray_close(WM_CLOSE, 2, 1, class), "{class}");
            assert!(!is_stray_close(WM_CLOSE, 1, 1, class));
            assert!(!is_stray_close(WM_CLOSE, 2, 0, class));
            assert!(!is_stray_close(0x0012, 2, 1, class));
        }
        assert!(!is_stray_close(WM_CLOSE, 2, 1, "#32770"));
        assert!(!is_stray_close(WM_CLOSE, 2, 1, "IME"));
    }

    #[test]
    fn the_ime_overlay_class_the_guard_disowns_is_also_a_stray_class_the_hook_forwards() {
        // 두 방어선(메시지 전달 · 소유자 지정)이 같은 창을 가리키지 않으면 한쪽이 바뀔 때
        // 다른 쪽이 조용히 어긋난다.
        assert!(STRAY_CLASSES.contains(&IME_OVERLAY_CLASS));
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: *const c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn PeekMessageW(
            msg: *mut RawMsg,
            hwnd: isize,
            filter_min: u32,
            filter_max: u32,
            remove_msg: u32,
        ) -> i32;
        fn TranslateMessage(msg: *const RawMsg) -> i32;
        fn DispatchMessageW(msg: *const RawMsg) -> isize;
    }

    #[repr(C)]
    struct RawMsg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
        lprivate: u32,
    }

    const PM_REMOVE: u32 = 0x0001;

    /// `tick()` 이 같은 프로세스의 모든 최상위 창 소유자를 갱신하므로, 실제 Win32 창을 띄우는
    /// 테스트끼리 병렬 실행 시 서로의 테스트 창을 가로채지 않도록 직렬화한다.
    static WIN32_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn pump_thread_messages() {
        let mut msg = RawMsg {
            hwnd: 0,
            message: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            pt_x: 0,
            pt_y: 0,
            lprivate: 0,
        };
        while unsafe { PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: extern "system" fn(isize, u32, usize, isize) -> isize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;

    /// 등록부터 창 만들기까지 — 실패하면(이름이 이미 다른 속성으로 등록돼 있는 등) 건너뛴다.
    fn make_test_window(class_name: &str) -> Option<isize> {
        let wide_class = wide(class_name);
        let class = WndClassW {
            style: 0,
            wnd_proc: default_wnd_proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: wide_class.as_ptr(),
        };
        // SAFETY: `class` 와 `wide_class` 는 이 호출이 끝나기 전까지 살아 있다.
        if unsafe { RegisterClassW(&class) } == 0 {
            return None;
        }
        let title = wide("cc-test");
        // SAFETY: 화면 밖(-32000,-32000)에 만들어 사용자 눈에 보이지 않는다(하네스와 같은 수법).
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                wide_class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                -32000,
                -32000,
                100,
                100,
                0,
                0,
                0,
                std::ptr::null(),
            )
        };
        if hwnd == 0 {
            None
        } else {
            Some(hwnd)
        }
    }

    extern "system" fn default_wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: 표준 기본 처리로 넘기기만 한다.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// `.NET` 의 `IsMainWindow` 판정 재현 — 소유자가 없고 보이면 후보다.
    fn is_dotnet_main_window_candidate(hwnd: isize) -> bool {
        (unsafe { GetWindow(hwnd, GW_OWNER) } == 0) && (unsafe { IsWindowVisible(hwnd) } != 0)
    }

    #[test]
    fn a_real_cross_thread_same_process_ime_overlay_window_is_disowned_and_stops_looking_like_the_main_window() {
        let _serial = WIN32_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 실제 버그의 전제(본 창과 "다른 스레드", "같은 프로세스")를 그대로 만든다 — 진짜
        // Win32 창 둘을 두 스레드에 띄우고, .NET 의 후보 판정을 그대로 재현해 본다.
        let Some(main_hwnd) = make_test_window("CcTestMainBug001") else {
            eprintln!("skip: 테스트 창을 만들지 못했다(헤드리스/권한 제약일 수 있다)");
            return;
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let overlay_thread = std::thread::spawn(move || {
            let Some(overlay_hwnd) = make_test_window(IME_OVERLAY_CLASS) else {
                let _ = tx.send(None);
                return;
            };
            let _ = tx.send(Some(overlay_hwnd));
            // 실제 Windows IME 스레드처럼 메시지 큐를 펌프하며 종료 신호를 기다린다.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                pump_thread_messages();
                if done_rx.try_recv().is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            unsafe { DestroyWindow(overlay_hwnd) };
            pump_thread_messages();
        });

        let Some(overlay_hwnd) = rx.recv().unwrap() else {
            unsafe { DestroyWindow(main_hwnd) };
            eprintln!("skip: 입력기 표시 창 흉내를 만들지 못했다");
            return;
        };

        // 전제 확인: 진짜 다른 스레드의, 같은 프로세스 창인가.
        let mut overlay_pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(overlay_hwnd, &mut overlay_pid) };
        assert_eq!(overlay_pid, unsafe { GetCurrentProcessId() }, "같은 프로세스여야 전제가 맞다");

        // 고치기 전: 소유자가 없고 보이므로 .NET 이 그대로 "본 창"으로 집어갈 수 있었다.
        assert!(
            is_dotnet_main_window_candidate(overlay_hwnd),
            "고치기 전 전제가 깨졌다 — 이 창은 소유자 없이 보여야 한다"
        );

        tick(main_hwnd);

        // 고친 뒤: 본 창이 소유자로 지정돼 더 이상 후보가 아니다.
        assert_eq!(unsafe { GetWindow(overlay_hwnd, GW_OWNER) }, main_hwnd);
        assert!(
            !is_dotnet_main_window_candidate(overlay_hwnd),
            "소유자를 지정했는데도 여전히 .NET 후보로 보인다"
        );
        // 본 창 자신은 당연히 그대로 후보다 — 넘어갈 곳이 있어야 고치는 의미가 있다.
        assert!(is_dotnet_main_window_candidate(main_hwnd));

        // 소유자가 지정된 다른 스레드 창을 파괴할 때 Windows 가 본 창 스레드에 동기 메시지를
        // 보낼 수 있으므로, 실제 UI 스레드처럼 메시지를 펌프하며 워커 스레드 종료를 기다린다.
        let _ = done_tx.send(());
        let join_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !overlay_thread.is_finished() && std::time::Instant::now() < join_deadline {
            pump_thread_messages();
            std::thread::sleep(Duration::from_millis(10));
        }
        overlay_thread.join().unwrap();
        unsafe { DestroyWindow(main_hwnd) };
        pump_thread_messages();
    }

    /// 12차 QA `BUG-003`: 클래스 이름이 `IME_OVERLAY_CLASS` 와 다른 보조 창도 똑같이
    /// 후보에서 빠져야 한다 — 그래야 실제 Windows 구성에서 이름이 조금 다르게 나오거나
    /// 전혀 다른 종류의 보조 창이 떠도 안전하다.
    #[test]
    fn a_stray_window_with_an_unrelated_class_name_is_also_disowned() {
        let _serial = WIN32_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(main_hwnd) = make_test_window("CcTestMainBug003") else {
            eprintln!("skip: 테스트 창을 만들지 못했다(헤드리스/권한 제약일 수 있다)");
            return;
        };
        let Some(other_hwnd) = make_test_window("CcTestUnrelatedStrayWnd") else {
            unsafe { DestroyWindow(main_hwnd) };
            eprintln!("skip: 보조 창을 만들지 못했다");
            return;
        };

        assert!(
            is_dotnet_main_window_candidate(other_hwnd),
            "고치기 전 전제가 깨졌다 — 이 창은 소유자 없이 보여야 한다"
        );
        assert_ne!(class_name_of(other_hwnd), IME_OVERLAY_CLASS, "이 시험의 핵심은 '이름이 달라도' 이다");

        tick(main_hwnd);

        assert_eq!(unsafe { GetWindow(other_hwnd, GW_OWNER) }, main_hwnd);
        assert!(
            !is_dotnet_main_window_candidate(other_hwnd),
            "이름이 다르다는 이유로 여전히 .NET 후보로 남아 있다"
        );

        unsafe { DestroyWindow(other_hwnd) };
        unsafe { DestroyWindow(main_hwnd) };
        pump_thread_messages();
    }

    /// 22차 QA `BUG-003`: 본 창 자신이 (원인이 무엇이든) 소유자가 생기거나 숨겨지면
    /// `.NET` 의 `MainWindowHandle` 판정에서 후보 자체가 사라진다 — `tick()` 이 그 두
    /// 전제를 매번 스스로 복구하는지 확인한다.
    #[test]
    fn tick_self_heals_the_main_window_losing_owner_or_visibility() {
        let _serial = WIN32_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(main_hwnd) = make_test_window("CcTestMainBug003SelfHeal") else {
            eprintln!("skip: 테스트 창을 만들지 못했다(헤드리스/권한 제약일 수 있다)");
            return;
        };
        let Some(bogus_owner) = make_test_window("CcTestBogusOwnerForBug003") else {
            unsafe { DestroyWindow(main_hwnd) };
            eprintln!("skip: 가짜 소유자 창을 만들지 못했다");
            return;
        };

        // 무언가가 본 창에 소유자를 지정한 상태를 흉내낸다.
        unsafe { SetWindowLongPtrW(main_hwnd, GWLP_HWNDPARENT, bogus_owner) };
        assert_eq!(unsafe { GetWindow(main_hwnd, GW_OWNER) }, bogus_owner, "전제 확인");

        tick(main_hwnd);

        assert_eq!(unsafe { GetWindow(main_hwnd, GW_OWNER) }, 0, "tick() 이 본 창의 소유자를 되돌리지 않았다");
        assert!(is_dotnet_main_window_candidate(main_hwnd), "복구 후에도 .NET 후보가 아니다");

        unsafe { DestroyWindow(bogus_owner) };
        unsafe { DestroyWindow(main_hwnd) };
        pump_thread_messages();
    }
}
