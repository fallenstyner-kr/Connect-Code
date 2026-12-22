//! GDI 화면 캡처 — 격자 모니터(또는 그 안의 영역). 모니터를 고르지 않았으면 주 모니터다.
use super::ffi;
use crate::desktop::driver::{DesktopError, Display, Frame, Rect};

/// `region` 이 없으면 격자 모니터 전체. 있으면 격자 모니터 안으로 잘라 넣는다(교집합이 비면 오류).
pub fn capture(display: Display, region: Option<Rect>) -> Result<Frame, DesktopError> {
    let area = match region {
        None => display.grid,
        Some(r) => clip(r, display.grid)
            .ok_or_else(|| DesktopError::CaptureUnavailable("the requested region is outside the display".into()))?,
    };
    let (width, height) = (area.width as u32, area.height as u32);
    // 전체 화면은 WGC 가 빠르다. 영역은 늘 GDI — 클릭 직전의 바이트 비교가 같은 경로끼리 이뤄진다.
    let fast = region.is_none().then(|| super::wgc::capture(area)).flatten().filter(|f| !is_blank(&f.bgra, f.width, f.height));
    let bgra = match fast {
        Some(frame) => frame.bgra,
        None => ffi::blit_screen(area.x, area.y, area.width, area.height).map_err(DesktopError::CaptureUnavailable)?,
    };
    if rejects_blank(region.is_some(), &bgra, width, height) {
        // 잠금 화면·최소화된 원격 세션에서 BitBlt 가 성공하고 검은 화면을 주는 경우가 있다 —
        // 빈 이미지를 성공으로 돌려주지 않는다. **전체 화면에만** 적용한다: 클릭 지점 주변의 작은 영역이
        // 순검정인 것(검은 영상·사진 뷰어 여백·검은 테마)은 정상이고, 그 영역은 바이트 비교에만 쓴다.
        return Err(DesktopError::CaptureUnavailable(
            "the screen image is blank (locked, minimized remote session, or protected content)".into(),
        ));
    }
    Ok(Frame { width, height, bgra })
}

/// 이 캡처를 "빈 화면"으로 보고 거부할지. 영역 캡처(`has_region`)는 검정이어도 정상이다.
fn rejects_blank(has_region: bool, bgra: &[u8], width: u32, height: u32) -> bool {
    !has_region && is_blank(bgra, width, height)
}

fn clip(r: Rect, bounds: Rect) -> Option<Rect> {
    let x0 = r.x.max(bounds.x);
    let y0 = r.y.max(bounds.y);
    let x1 = (r.x + r.width).min(bounds.x + bounds.width);
    let y1 = (r.y + r.height).min(bounds.y + bounds.height);
    (x1 > x0 && y1 > y0).then_some(Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
}

/// 모든 표본 픽셀의 RGB 가 0 인가 — 4픽셀 간격(1/16 표본)으로 빠르게 본다.
fn is_blank(bgra: &[u8], width: u32, height: u32) -> bool {
    let (w, h) = (width as usize, height as usize);
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let i = (y * w + x) * 4;
            if bgra[i] != 0 || bgra[i + 1] != 0 || bgra[i + 2] != 0 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_black_is_blank_and_a_lit_sample_is_not() {
        let mut px = vec![0u8; 16 * 16 * 4];
        assert!(is_blank(&px, 16, 16));
        // 표본 간격(4)에 걸리는 픽셀 (8, 4) 를 밝힌다.
        px[(4 * 16 + 8) * 4 + 2] = 1;
        assert!(!is_blank(&px, 16, 16));
    }

    #[test]
    fn only_a_full_screen_capture_is_rejected_as_blank() {
        let black = vec![0u8; 16 * 16 * 4];
        let mut lit = black.clone();
        lit[(4 * 16 + 8) * 4 + 2] = 1;
        assert!(rejects_blank(false, &black, 16, 16), "a black full screen is a locked or remote session");
        assert!(!rejects_blank(true, &black, 16, 16), "a black patch around the click is normal");
        assert!(!rejects_blank(false, &lit, 16, 16));
        assert!(!rejects_blank(true, &lit, 16, 16));
    }

    #[test]
    fn region_is_clipped_to_the_primary_display() {
        let primary = Rect { x: 0, y: 0, width: 100, height: 50 };
        assert_eq!(clip(Rect { x: 90, y: 40, width: 30, height: 30 }, primary), Some(Rect { x: 90, y: 40, width: 10, height: 10 }));
        assert_eq!(clip(Rect { x: -5, y: -5, width: 10, height: 10 }, primary), Some(Rect { x: 0, y: 0, width: 5, height: 5 }));
        assert_eq!(clip(Rect { x: 200, y: 0, width: 10, height: 10 }, primary), None);
    }
}
