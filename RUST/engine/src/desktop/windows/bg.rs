//! 백그라운드 모드(P4-8) — 대상 프로세스의 창만 읽고, 그 창에만 메시지를 보낸다. 포인터·앞 창은 건드리지 않는다.
use super::{ffi, focus, uia};
use crate::desktop::background::{key_lparam, BgMsg, Candidate, OpenMenus};
use crate::desktop::driver::{DesktopError, Frame, Point, Rect, WindowRef};

const WS_EX_TOOLWINDOW: u32 = 0x80;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const GWL_STYLE: i32 = -16;
const ES_PASSWORD: u32 = 0x20;
/// 합성 화면의 화소 상한(약 256MiB) — 비정상적으로 큰 창이 메모리를 잡아먹지 않게. 모니터 여러 대에 걸친 창은 담는다.
const MAX_PIXELS: i64 = 8192 * 8192;
/// 콤보 상자 펼침 목록·기본 메뉴 — 도구 창이지만 대상 앱 화면의 일부다. 제목이 없어 연결 후보에는 들지 않는다.
const DROP_CLASSES: [&str; 2] = ["#32768", "ComboLBox"];
/// 앞 창을 바꾸면 닫히는 창들 — 새로 열렸으면 원래 창을 바로 되돌리지 않는다.
const POPUP_CLASSES: [&str; 4] = ["#32768", "ComboLBox", "Microsoft.UI.Content.PopupWindowSiteBridge", "Xaml_WindowedPopupClass"];

/// Store 앱은 프레임 호스트의 창 안에 산다 — 실제 앱 프로세스와 그 창을 찾는다. 일반 창은 그대로다.
fn owner(hwnd: isize, pid: u32) -> (u32, isize) {
    let framed = ffi::class_name(hwnd) == "ApplicationFrameWindow"
        && ffi::process_exe_name(pid).is_some_and(|exe| exe.eq_ignore_ascii_case("ApplicationFrameHost.exe"));
    if framed {
        for child in ffi::child_windows(hwnd) {
            let (_, child_pid) = ffi::window_pid(child);
            if child_pid != pid && ffi::class_name(child) == "Windows.UI.Core.CoreWindow" {
                return (child_pid, child);
            }
        }
    }
    (pid, hwnd)
}

/// 목록·화면에 넣는 창인가. 도구 창은 빼지만 [`DROP_CLASSES`] 는 넣는다(plan/47 D-06). `class` 는 도구 창일 때만 읽는다.
fn listed(ex_style: u32, class: impl FnOnce() -> String) -> bool {
    ex_style & WS_EX_TOOLWINDOW == 0 || ex_style & WS_EX_APPWINDOW != 0 || DROP_CLASSES.contains(&class().as_str())
}

/// 대상 앱에 열려 있는 메뉴·펼침 목록 — 팝업 창은 창 이름만으로 세고, 창 안에 그려지는 메뉴(웹·XAML)는 UI Automation 으로 읽는다.
pub fn popups(pid: u32, start: u64) -> OpenMenus {
    let windows = windows_of(pid, start);
    let (separate, apps): (Vec<_>, Vec<_>) =
        windows.iter().map(|(window, _)| window.hwnd).partition(|&hwnd| POPUP_CLASSES.contains(&ffi::class_name(hwnd).as_str()));
    OpenMenus { windows: separate.len(), inside: apps.into_iter().map(uia::menus_in).sum() }
}

/// 화면에 보이는 앱 창들(앞에서 뒤 순서) — (창, 실제 앱 창, 사각형).
fn app_windows() -> Vec<(WindowRef, isize, Rect)> {
    ffi::top_level_windows()
        .into_iter()
        .filter(|w| !w.cloaked && w.rect.2 > 0 && w.rect.3 > 0)
        .filter(|w| listed(w.ex_style, || ffi::class_name(w.hwnd)))
        .filter_map(|w| {
            let (pid, inner) = owner(w.hwnd, w.pid);
            let window = WindowRef { hwnd: w.hwnd, pid, exe: ffi::process_exe_name(pid).unwrap_or_default(), title: ffi::window_title(w.hwnd) };
            (!focus::is_own_window(&window)).then_some((window, inner, Rect { x: w.rect.0, y: w.rect.1, width: w.rect.2, height: w.rect.3 }))
        })
        .collect()
}

pub fn candidates() -> Vec<Candidate> {
    app_windows()
        .into_iter()
        .filter(|(w, _, _)| !w.title.is_empty())
        .filter_map(|(window, _, _)| Some(Candidate { start: ffi::process_start(window.pid)?, window }))
        .collect()
}

/// 대상 프로세스의 보이는 창들(앞에서 뒤). 프로세스가 끝났거나 PID 가 재사용됐으면 비어 있다.
pub fn windows_of(pid: u32, start: u64) -> Vec<(WindowRef, Rect)> {
    if ffi::process_start(pid) != Some(start) {
        return Vec::new();
    }
    app_windows().into_iter().filter(|(w, _, _)| w.pid == pid).map(|(w, _, rect)| (w, rect)).collect()
}

fn too_large(region: Rect) -> bool {
    i64::from(region.width) * i64::from(region.height) > MAX_PIXELS
}

/// 대상 창만 그려 검정 바탕에 합친다. 다른 창의 픽셀은 버퍼에 들어오지 않는다. 화면 전체로 물러서지 않는다.
pub fn capture(pid: u32, start: u64) -> Result<(Frame, Rect), DesktopError> {
    let fail = |why: &str| DesktopError::CaptureUnavailable(why.to_string());
    let windows = windows_of(pid, start);
    let region = crate::desktop::background::union(windows.iter().map(|(_, r)| *r)).ok_or_else(|| fail("the target app has no window on screen"))?;
    if too_large(region) {
        return Err(fail("the target windows are too large"));
    }
    let mut frame = Frame { width: region.width as u32, height: region.height as u32, bgra: vec![0; region.width as usize * region.height as usize * 4] };
    frame.bgra.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    // 뒤에 있는 창부터 — 앞 창이 덮는다.
    for (window, rect) in windows.iter().rev() {
        let (hwnd, width, height) = (window.hwnd, rect.width, rect.height);
        let pixels = crate::desktop::background::bounded_window_call(hwnd, crate::desktop::background::WINDOW_CALL_TIMEOUT, move || {
            ffi::print_window(hwnd, width, height)
        })
        .ok_or_else(|| fail("the target window is not responding"))?
        .map_err(DesktopError::CaptureUnavailable)?;
        // 그리는 사이에 창이 다른 앱의 것이 됐으면(프레임 재사용) 버린다.
        if owner(window.hwnd, ffi::window_pid(window.hwnd).1).0 != pid || ffi::process_start(pid) != Some(start) {
            return Err(fail("the target window changed owner while it was being read"));
        }
        crate::desktop::background::blit(&mut frame, region, &pixels, *rect);
    }
    Ok((frame, region))
}

/// 점 아래의 가장 깊은 자식 창이 대상 최상위 창 `root` 의 것일 때만 보낸다.
pub fn post(root: isize, message: &BgMsg) -> Result<(), DesktopError> {
    let under = |at: Point| {
        ffi::window_from_point(at.x, at.y)
            .filter(|h| ffi::root_of(*h) == root)
            .ok_or_else(|| DesktopError::Os("off-target-window".into()))
    };
    match *message {
        BgMsg::Mouse { msg, at, wparam } => ffi::post_at_client(under(at)?, msg, wparam, at.x, at.y),
        // `WM_MOUSEWHEEL` 의 좌표는 클라이언트가 아니라 화면 좌표다.
        BgMsg::Wheel { at, delta } => ffi::post(
            under(at)?,
            crate::desktop::background::WM_MOUSEWHEEL,
            ((delta as u16) as usize) << 16,
            crate::desktop::background::point_lparam(at.x, at.y),
        ),
        BgMsg::Key { msg, vk, extended } => {
            ffi::post(key_target(root), msg, vk as usize, key_lparam(msg, ffi::scan_code(vk), extended))
        }
        BgMsg::Char { unit } => ffi::post(key_target(root), crate::desktop::background::WM_CHAR, unit as usize, 1),
    }
    .map_err(DesktopError::Os)
}

/// 그 창 스레드의 키 입력 칸. 배경 창은 포커스가 비어 있는 일이 흔해 캐럿 → 활성 창 순으로 물러선다.
fn key_target(root: isize) -> isize {
    let inner = owner(root, ffi::window_pid(root).1).1;
    let (thread, _) = ffi::window_pid(inner);
    ffi::thread_windows(thread).into_iter().find(|h| *h != 0 && (ffi::root_of(*h) == root || ffi::root_of(*h) == inner)).unwrap_or(inner)
}

/// 비밀번호 칸에 글을 넣지 않는다. 표준 입력 칸은 창 스타일로 알고, 그 밖(웹·UWP)은 창에 비밀번호 칸이 하나라도
/// 있거나 읽을 수 없으면 안전하지 않다고 본다.
pub fn typing_safe(root: isize) -> bool {
    let target = key_target(root);
    let class = ffi::class_name(target).to_ascii_lowercase();
    if class == "edit" || class.starts_with("richedit") || class.starts_with("windowsforms10.edit") {
        return ffi::window_style(target, GWL_STYLE) & ES_PASSWORD == 0;
    }
    uia::has_password(root, ffi::current_pid()) == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_across_three_4k_monitors_is_not_too_large() {
        let region = |width, height| Rect { x: -3840, y: 0, width, height };
        assert!(!too_large(region(3 * 3840, 2160)) && !too_large(region(8192, 8192)));
        assert!(too_large(region(20_000, 20_000)));
    }

    #[test]
    fn menus_are_listed_although_they_are_tool_windows() {
        assert!(listed(0, || unreachable!("보통 창은 클래스를 읽지 않는다")));
        assert!(listed(WS_EX_TOOLWINDOW, || "#32768".into()));
        assert!(listed(WS_EX_TOOLWINDOW, || "ComboLBox".into()), "콤보 상자 펼침 목록도 화면의 일부다");
        assert!(listed(WS_EX_TOOLWINDOW | WS_EX_APPWINDOW, || "x".into()));
        assert!(!listed(WS_EX_TOOLWINDOW, || "SysShadow".into()));
    }
}
