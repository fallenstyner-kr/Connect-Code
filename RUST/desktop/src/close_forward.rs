//! 이벤트 루프의 내부 창으로 간 종료 신호를 본 창으로 넘긴다 (BUG-611).
//!
//! tao 의 `Tao Thread Event Target` 창은 보이는 최상위 창이라, `taskkill` 이나 .NET
//! `CloseMainWindow` 같은 바깥 도구가 `WM_CLOSE` 를 보낼 수 있다. 기본 처리는 그 창을
//! 없애 앱이 끝나지 못하게 만든다.

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

const WM_CLOSE: u32 = 0x0010;
const EVENT_TARGET_CLASS: &str = "Tao Thread Event Target";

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
}

/// 본 창으로 넘겨야 하는 종료 신호인가.
fn is_stray_close(message: u32, target: isize, main: isize, target_class: &str) -> bool {
    message == WM_CLOSE && main != 0 && target != main && target_class == EVENT_TARGET_CLASS
}

/// tao 메시지 훅 — `true` 면 이 메시지는 처리된 것이다.
pub fn hook(main_window: Arc<Mutex<isize>>) -> impl FnMut(*const c_void) -> bool + 'static {
    move |message| {
        // SAFETY: tao 는 훅에 자신이 방금 꺼낸 `MSG` 의 주소를 넘긴다.
        let head = unsafe { &*(message as *const MsgHead) };
        if head.message != WM_CLOSE {
            return false;
        }
        let main = *main_window.lock().unwrap();
        let mut name = [0u16; 64];
        // SAFETY: 길이를 함께 넘긴 지역 버퍼.
        let length = unsafe { GetClassNameW(head.hwnd, name.as_mut_ptr(), name.len() as i32) };
        let class = String::from_utf16_lossy(&name[..length.max(0) as usize]);
        if !is_stray_close(head.message, head.hwnd, main, &class) {
            return false;
        }
        // SAFETY: 본 창 핸들에 메시지를 넣는 것뿐이다. 이미 닫힌 창이면 실패하고 끝난다.
        unsafe { PostMessageW(main, WM_CLOSE, 0, 0) };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_close_sent_to_the_event_target_is_forwarded() {
        assert!(is_stray_close(WM_CLOSE, 2, 1, EVENT_TARGET_CLASS));
        assert!(!is_stray_close(WM_CLOSE, 1, 1, EVENT_TARGET_CLASS));
        assert!(!is_stray_close(WM_CLOSE, 2, 0, EVENT_TARGET_CLASS));
        assert!(!is_stray_close(WM_CLOSE, 2, 1, "#32770"));
        assert!(!is_stray_close(0x0012, 2, 1, EVENT_TARGET_CLASS));
    }
}
