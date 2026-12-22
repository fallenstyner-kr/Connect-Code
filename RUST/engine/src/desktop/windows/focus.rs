//! 앞 창·포커스·창 소속 판정 (P2b). 모든 `unsafe` 는 `ffi.rs` 에 있다.
use super::ffi;
use crate::desktop::driver::{FocusRef, Integrity, Point, Rect, WindowRef};
use std::sync::OnceLock;

fn window_ref(hwnd: ffi::HWND) -> WindowRef {
    let (_, pid) = ffi::window_pid(hwnd);
    WindowRef { hwnd, pid, exe: ffi::process_exe_name(pid).unwrap_or_default(), title: ffi::window_title(hwnd) }
}

pub fn foreground() -> Option<WindowRef> {
    ffi::foreground_root().map(window_ref)
}

/// 사용자가 보던 앱 창(P4-2): Z 순서에서 Connect Code·도구 창·덧씌움 창·작은 창·바탕 화면이 아닌 첫 창.
/// 항상 위 창(시계·위젯 따위)은 다른 후보가 없을 때만 고른다.
pub fn front_app_window() -> Option<WindowRef> {
    const WS_EX_TOPMOST: u32 = 0x8;
    const WS_EX_TOOLWINDOW: u32 = 0x80;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    let usable = |w: &ffi::TopWindow| {
        if w.cloaked || w.ex_style & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE) != 0 || w.rect.2 < 100 || w.rect.3 < 60 {
            return None;
        }
        let window = window_ref(w.hwnd);
        let desktop = window.title == "Program Manager" && window.exe.eq_ignore_ascii_case("explorer.exe");
        (!window.title.is_empty() && !desktop && !is_own_window(&window)).then_some(window)
    };
    let windows = ffi::top_level_windows();
    windows
        .iter()
        .filter(|w| w.ex_style & WS_EX_TOPMOST == 0)
        .find_map(usable)
        .or_else(|| windows.iter().find_map(usable))
}

pub fn focused_control(window: &WindowRef) -> Option<FocusRef> {
    let (thread, _) = ffi::window_pid(window.hwnd);
    ffi::focus_of(thread).map(|hwnd| FocusRef { hwnd })
}

pub fn window_at(p: Point) -> Option<WindowRef> {
    ffi::root_window_at(p.x, p.y).map(window_ref)
}

/// 대상 프로세스가 우리보다 높은 무결성이면 `Higher` — `SendInput` 이 조용히 막힌다(UIPI).
pub fn integrity(window: &WindowRef) -> Integrity {
    match ffi::process_integrity(window.pid) {
        None => Integrity::Unknown,
        Some(rid) if rid > ffi::own_integrity() => Integrity::Higher,
        Some(_) => Integrity::Same,
    }
}

/// 호스트가 넘긴 자기 프로세스 id 들 (`CONNECT_DESKTOP_HOST_PID`, 쉼표 구분) — 엔진이 호스트의 자식일 때 호스트 창도 자기 창이다.
fn host_pids() -> &'static Vec<u32> {
    static PIDS: OnceLock<Vec<u32>> = OnceLock::new();
    PIDS.get_or_init(|| {
        std::env::var("CONNECT_DESKTOP_HOST_PID")
            .map(|v| v.split(',').filter_map(|p| p.trim().parse().ok()).collect())
            .unwrap_or_default()
    })
}

/// 자기 창인가: 이 프로세스·호스트 프로세스, 또는 다른 인스턴스의 Connect Code 도 자기 창으로 본다(대상이 되면 안 된다).
pub fn is_own_window(window: &WindowRef) -> bool {
    const OWN_EXES: [&str; 3] = ["connect-desktop.exe", "connect-engine.exe", "connect-harness.exe"];
    window.pid == ffi::current_pid()
        || host_pids().contains(&window.pid)
        || OWN_EXES.iter().any(|exe| window.exe.eq_ignore_ascii_case(exe))
}

/// 캡처에 그대로 찍히는 자기 창들의 사각형 — 화면을 모델에 보내기 전에 검게 칠한다.
/// 표시 제외(`WDA_EXCLUDEFROMCAPTURE`)가 이미 걸린 창은 빼므로 평소(호스트가 걸어 둔 경우)에는 비어 있다.
///
/// 다른 창이 가리고 있는 부분은 칠하지 않는다 — 뒤에 숨은 다른 인스턴스의 Connect Code 때문에 앞에 있는 앱까지
/// 검게 되면 모델이 아무것도 못 본다. 가렸는지 확실하지 않으면(투명 덧씌움·가려짐 불확실) 칠하는 쪽으로 기운다.
pub fn own_window_rects() -> Vec<Rect> {
    let windows: Vec<(ffi::TopWindow, bool)> = ffi::top_level_windows()
        .into_iter()
        .map(|w| {
            let exe = ffi::process_exe_name(w.pid).unwrap_or_default();
            let own = is_own_window(&WindowRef { hwnd: 0, pid: w.pid, exe, title: String::new() });
            (w, own)
        })
        .collect();
    visible_own_rects(&windows)
}

/// `WS_EX_TRANSPARENT` — 뒤가 그대로 비치는 덧씌움 창.
const WS_EX_TRANSPARENT: u32 = 0x20;
/// 가림 창을 줄이는 폭 — 그림자·크기 조절 테두리(보이지 않는 가장자리)는 가림으로 치지 않는다.
const OCCLUDER_SHRINK: i32 = 12;

fn rect_of(w: &ffi::TopWindow) -> Rect {
    Rect { x: w.rect.0, y: w.rect.1, width: w.rect.2, height: w.rect.3 }
}

/// 앞에서 뒤 순서의 창 목록(`(창, 자기 창인가)`)에서, 자기 창의 실제로 보이는 조각들.
fn visible_own_rects(windows: &[(ffi::TopWindow, bool)]) -> Vec<Rect> {
    let mut out = Vec::new();
    for (i, (w, own)) in windows.iter().enumerate() {
        if !*own || w.affinity != 0 || w.cloaked || w.rect.2 <= 0 || w.rect.3 <= 0 {
            continue;
        }
        // 캡처에 찍히지 않는 창(표시 제외)·가려진 창·투명 덧씌움·자기 창은 뒤를 가리지 못한다.
        let occluders: Vec<Rect> = windows[..i]
            .iter()
            .filter(|(o, o_own)| !*o_own && o.affinity == 0 && !o.cloaked && o.ex_style & WS_EX_TRANSPARENT == 0)
            .filter_map(|(o, _)| {
                let r = rect_of(o);
                let (width, height) = (r.width - 2 * OCCLUDER_SHRINK, r.height - 2 * OCCLUDER_SHRINK);
                (width > 0 && height > 0).then_some(Rect { x: r.x + OCCLUDER_SHRINK, y: r.y + OCCLUDER_SHRINK, width, height })
            })
            .collect();
        out.extend(subtract_all(rect_of(w), &occluders));
    }
    out
}

/// `rect` 에서 `cut` 들을 모두 뺀 나머지 조각들.
fn subtract_all(rect: Rect, cuts: &[Rect]) -> Vec<Rect> {
    let mut pieces = vec![rect];
    for cut in cuts {
        pieces = pieces.into_iter().flat_map(|p| subtract(p, *cut)).collect();
        if pieces.is_empty() {
            break;
        }
    }
    pieces
}

/// `p` 에서 `cut` 을 뺀 조각(최대 4개: 위·아래·왼쪽·오른쪽).
fn subtract(p: Rect, cut: Rect) -> Vec<Rect> {
    let (px2, py2) = (p.x + p.width, p.y + p.height);
    let (cx2, cy2) = (cut.x + cut.width, cut.y + cut.height);
    let (ix1, iy1, ix2, iy2) = (p.x.max(cut.x), p.y.max(cut.y), px2.min(cx2), py2.min(cy2));
    if ix1 >= ix2 || iy1 >= iy2 {
        return vec![p];
    }
    let mut parts = Vec::new();
    if iy1 > p.y {
        parts.push(Rect { x: p.x, y: p.y, width: p.width, height: iy1 - p.y });
    }
    if iy2 < py2 {
        parts.push(Rect { x: p.x, y: iy2, width: p.width, height: py2 - iy2 });
    }
    if ix1 > p.x {
        parts.push(Rect { x: p.x, y: iy1, width: ix1 - p.x, height: iy2 - iy1 });
    }
    if ix2 < px2 {
        parts.push(Rect { x: ix2, y: iy1, width: px2 - ix2, height: iy2 - iy1 });
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_an_own_window_and_other_exes_are_not() {
        let mine = WindowRef { hwnd: 1, pid: ffi::current_pid(), exe: "whatever.exe".into(), title: String::new() };
        assert!(is_own_window(&mine));
        let notepad = WindowRef { hwnd: 2, pid: 4, exe: "notepad.exe".into(), title: String::new() };
        assert!(!is_own_window(&notepad));
        let another = WindowRef { hwnd: 3, pid: 5, exe: "Connect-Desktop.EXE".into(), title: String::new() };
        assert!(is_own_window(&another), "다른 인스턴스의 Connect Code 도 대상이 되면 안 된다");
    }

    fn win(rect: (i32, i32, i32, i32)) -> ffi::TopWindow {
        ffi::TopWindow { hwnd: 0, pid: 1, rect, affinity: 0, cloaked: false, ex_style: 0 }
    }
    fn intersects(a: &Rect, b: &Rect) -> bool {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    }
    fn area(rects: &[Rect]) -> i64 {
        rects.iter().map(|r| r.width as i64 * r.height as i64).sum()
    }

    #[test]
    fn own_window_hidden_behind_another_app_is_not_masked() {
        // 앞: 계산기(전체 화면), 뒤: 다른 인스턴스의 Connect Code(전체 화면).
        let list = [(win((0, 0, 1000, 800)), false), (win((0, 0, 1000, 800)), true)];
        let rects = visible_own_rects(&list);
        // 가림 창을 12px 줄여 계산하므로 가장자리 12px 띠만 남는다 — 가운데(앞 앱이 보이는 곳)는 칠하지 않는다.
        assert!(area(&rects) < 1000 * 800 / 10, "{}", area(&rects));
        assert!(rects.iter().all(|r| !intersects(r, &Rect { x: 12, y: 12, width: 976, height: 776 })));
    }

    #[test]
    fn own_window_in_front_or_partly_covered_is_masked_where_visible() {
        let in_front = [(win((0, 0, 1000, 800)), true), (win((0, 0, 1000, 800)), false)];
        assert_eq!(area(&visible_own_rects(&in_front)), 1000 * 800);
        // 오른쪽 절반을 다른 창이 덮음(가림 창은 12px 줄여 계산하므로 그만큼 더 칠한다).
        let half = [(win((500, 0, 500, 800)), false), (win((0, 0, 1000, 800)), true)];
        let masked = area(&visible_own_rects(&half));
        assert!(masked > 500 * 800 && masked < 1000 * 800, "{masked}");
        let rects = visible_own_rects(&half);
        assert!(rects.iter().all(|r| !intersects(r, &Rect { x: 512, y: 12, width: 476, height: 776 })), "가린 안쪽은 칠하지 않는다");
    }

    #[test]
    fn transparent_overlay_cloaked_and_excluded_windows_do_not_hide_an_own_window() {
        let mut overlay = win((0, 0, 1000, 800));
        overlay.ex_style = WS_EX_TRANSPARENT;
        let mut cloaked = win((0, 0, 1000, 800));
        cloaked.cloaked = true;
        let mut excluded = win((0, 0, 1000, 800));
        excluded.affinity = 0x11;
        for blocker in [overlay, cloaked, excluded] {
            let list = [(blocker, false), (win((0, 0, 1000, 800)), true)];
            assert_eq!(area(&visible_own_rects(&list)), 1000 * 800, "가리지 못하는 창이 가린 것으로 처리됨");
        }
    }

    #[test]
    fn cloaked_or_already_excluded_own_windows_are_never_masked() {
        let mut cloaked = win((0, 0, 100, 100));
        cloaked.cloaked = true;
        let mut excluded = win((0, 0, 100, 100));
        excluded.affinity = 0x11;
        assert!(visible_own_rects(&[(cloaked, true), (excluded, true)]).is_empty());
    }

    #[test]
    fn subtract_covers_exactly_the_remainder() {
        let p = Rect { x: 0, y: 0, width: 100, height: 100 };
        let cut = Rect { x: 40, y: 40, width: 20, height: 20 };
        let parts = subtract(p, cut);
        assert_eq!(area(&parts), 100 * 100 - 20 * 20);
        assert_eq!(subtract(p, Rect { x: 200, y: 0, width: 5, height: 5 }).len(), 1);
        assert!(subtract(p, Rect { x: -5, y: -5, width: 200, height: 200 }).is_empty());
    }
}
