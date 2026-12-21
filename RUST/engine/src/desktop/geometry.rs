//! 좌표 변환 — 0..=1000 격자 ↔ 물리 픽셀 ↔ `SendInput` 절대 좌표. 순수 함수만 둔다.
//! opensky runner.js `toScreen`, input-guard.js `windowsClick`, headless/target.js `patch` 에 대응한다.
use super::driver::{Point, Rect};

/// 패치 크기 — opensky `headless/target.js` 와 같다.
pub const PATCH_WIDTH: i32 = 240;
pub const PATCH_HEIGHT: i32 = 108;

/// 0..=1000 격자 → 물리 픽셀. 화면 밖으로 나가지 않는다.
pub fn to_screen(display: &Rect, gx: f64, gy: f64) -> Point {
    let axis = |g: f64, origin: i32, size: i32| {
        let scaled = (g * size as f64 / 1000.0).round() as i32;
        origin + scaled.clamp(0, (size - 1).max(0))
    };
    Point { x: axis(gx, display.x, display.width), y: axis(gy, display.y, display.height) }
}

/// 물리 픽셀 → 격자. 화면 밖이면 `None`.
pub fn to_grid(display: &Rect, p: Point) -> Option<(f64, f64)> {
    if display.width <= 0 || display.height <= 0 {
        return None;
    }
    let (dx, dy) = (p.x - display.x, p.y - display.y);
    if dx < 0 || dy < 0 || dx >= display.width || dy >= display.height {
        return None;
    }
    Some((dx as f64 * 1000.0 / display.width as f64, dy as f64 * 1000.0 / display.height as f64))
}

/// `SendInput` 절대 좌표(`MOUSEEVENTF_VIRTUALDESK`): 가상 데스크톱 기준 0..=65535.
/// 올림(`ceil`)이다 — Windows 가 내림으로 되돌리므로 같은 픽셀에 떨어진다. **정수 연산**으로 해서 부동소수 오차를 막는다.
pub fn to_absolute(virtual_desk: &Rect, p: Point) -> (i32, i32) {
    let step = |v: i32, origin: i32, size: i32| -> i32 {
        let size = size.max(1) as i64;
        (((v - origin) as i64 * 65_536 + size - 1) / size) as i32
    };
    (step(p.x, virtual_desk.x, virtual_desk.width), step(p.y, virtual_desk.y, virtual_desk.height))
}

/// 대상 주변 비교 패치: 약 240×108 물리 px, 화면 안으로 밀어 넣는다.
pub fn patch_around(display: &Rect, center: Point) -> Rect {
    let width = display.width.min(PATCH_WIDTH);
    let height = display.height.min(PATCH_HEIGHT);
    let clamp = |v: i32, origin: i32, size: i32, extent: i32| (v - extent / 2).clamp(origin, origin + size - extent);
    Rect {
        x: clamp(center.x, display.x, display.width, width),
        y: clamp(center.y, display.y, display.height, height),
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: Rect = Rect { x: 0, y: 0, width: 2560, height: 1440 };

    #[test]
    fn grid_corners_map_inside_display() {
        assert_eq!(to_screen(&DISPLAY, 0.0, 0.0), Point { x: 0, y: 0 });
        assert_eq!(to_screen(&DISPLAY, 1000.0, 1000.0), Point { x: 2559, y: 1439 });
    }

    #[test]
    fn grid_mid_rounds() {
        assert_eq!(to_screen(&DISPLAY, 500.0, 500.0), Point { x: 1280, y: 720 });
        assert_eq!(to_screen(&Rect { x: 0, y: 0, width: 1001, height: 1001 }, 500.0, 1.0), Point { x: 501, y: 1 });
    }

    #[test]
    fn grid_respects_a_nonzero_origin() {
        let shifted = Rect { x: 100, y: 50, width: 1000, height: 500 };
        assert_eq!(to_screen(&shifted, 0.0, 0.0), Point { x: 100, y: 50 });
        assert_eq!(to_screen(&shifted, 1000.0, 1000.0), Point { x: 1099, y: 549 });
    }

    #[test]
    fn to_grid_round_trips_and_rejects_outside() {
        let (gx, gy) = to_grid(&DISPLAY, Point { x: 1280, y: 720 }).unwrap();
        assert!((gx - 500.0).abs() < 1e-9 && (gy - 500.0).abs() < 1e-9);
        assert!(to_grid(&DISPLAY, Point { x: -1, y: 0 }).is_none());
        assert!(to_grid(&DISPLAY, Point { x: 2560, y: 0 }).is_none());
        assert!(to_grid(&DISPLAY, Point { x: 0, y: 1440 }).is_none());
        assert!(to_grid(&Rect { x: 0, y: 0, width: 0, height: 0 }, Point { x: 0, y: 0 }).is_none());
    }

    /// Windows 는 절대 좌표를 `floor(a * size / 65536) + origin` 으로 되돌린다.
    fn windows_back(desk: &Rect, a: (i32, i32)) -> Point {
        Point {
            x: ((a.0 as i64 * desk.width as i64) / 65_536) as i32 + desk.x,
            y: ((a.1 as i64 * desk.height as i64) / 65_536) as i32 + desk.y,
        }
    }

    #[test]
    fn absolute_round_trips_on_negative_origin() {
        let desk = Rect { x: -1920, y: 0, width: 4480, height: 1440 };
        for x in -1920..2560 {
            let p = Point { x, y: (x + 1920).rem_euclid(1440) };
            assert_eq!(windows_back(&desk, to_absolute(&desk, p)), p, "{p:?}");
        }
        assert_eq!(to_absolute(&desk, Point { x: -1920, y: 0 }), (0, 0));
    }

    #[test]
    fn absolute_round_trips_on_every_pixel_of_a_normal_display() {
        for desk in [Rect { x: 0, y: 0, width: 1920, height: 1080 }, Rect { x: 0, y: 0, width: 3840, height: 2160 }] {
            for y in (0..desk.height).step_by(7) {
                for x in 0..desk.width {
                    let p = Point { x, y };
                    assert_eq!(windows_back(&desk, to_absolute(&desk, p)), p);
                }
            }
        }
    }

    #[test]
    fn patch_stays_inside_display() {
        for center in [Point { x: 0, y: 0 }, Point { x: 2559, y: 1439 }, Point { x: 1280, y: 0 }, Point { x: 5, y: 1439 }, Point { x: 1280, y: 720 }] {
            let patch = patch_around(&DISPLAY, center);
            assert_eq!((patch.width, patch.height), (240, 108));
            assert!(patch.x >= 0 && patch.y >= 0 && patch.x + patch.width <= 2560 && patch.y + patch.height <= 1440, "{patch:?}");
        }
        assert_eq!(patch_around(&DISPLAY, Point { x: 1280, y: 720 }), Rect { x: 1160, y: 666, width: 240, height: 108 });
    }

    #[test]
    fn patch_shrinks_on_a_tiny_display() {
        let tiny = Rect { x: 0, y: 0, width: 100, height: 50 };
        let patch = patch_around(&tiny, Point { x: 99, y: 49 });
        assert_eq!(patch, Rect { x: 0, y: 0, width: 100, height: 50 });
    }
}
