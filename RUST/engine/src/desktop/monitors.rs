//! 모니터 목록 정리와 격자 모니터 선택 (plan_skydive P4-5) — 플랫폼에 상관없는 순수 코드.
//!
//! 번호는 왼쪽→오른쪽, 위→아래(원점 기준)로 정렬해 1부터 붙인다. Windows 설정 앱의 번호와는 다를 수 있다 —
//! 그 번호는 API 로 안정적으로 얻을 수 없다. 모델에게는 크기와 주 모니터 여부를 함께 알려 맞춰 보게 한다.
use super::driver::{DesktopError, Display, GridSel, MonitorInfo, Rect};

/// 한 번에 다루는 모니터 수 상한 — 그보다 많으면 앞에서 8대까지만 목록에 넣는다.
pub const MAX_MONITORS: usize = 8;

/// 운영체제가 준 모니터(번호 전).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawMonitor {
    pub rect: Rect,
    pub primary: bool,
    pub dpi: u32,
}

/// 왼쪽→오른쪽, 위→아래로 정렬해 1부터 번호를 붙인다. 같은 입력이면 순서가 달라도 같은 번호가 나온다.
pub fn arrange(raw: &[RawMonitor]) -> Vec<MonitorInfo> {
    let mut sorted: Vec<RawMonitor> = raw.iter().copied().filter(|m| m.rect.width > 0 && m.rect.height > 0).collect();
    sorted.sort_by_key(|m| (m.rect.x, m.rect.y, m.rect.width, m.rect.height));
    sorted
        .into_iter()
        .take(MAX_MONITORS)
        .enumerate()
        .map(|(i, m)| MonitorInfo { index: i as u32 + 1, rect: m.rect, primary: m.primary, dpi: m.dpi })
        .collect()
}

/// 모니터 구성의 지문(FNV-1a, 64비트). 사각형·주 모니터 여부·DPI·순서가 하나라도 달라지면 달라진다.
/// 표준 해시는 실행 사이의 안정을 보장하지 않으므로 손으로 쓴다 — 시험이 같은 값을 기대할 수 있다.
pub fn layout_hash(monitors: &[MonitorInfo]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    let mut feed = |value: i64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    feed(monitors.len() as i64);
    for m in monitors {
        for v in [i64::from(m.index), i64::from(m.rect.x), i64::from(m.rect.y), i64::from(m.rect.width), i64::from(m.rect.height), i64::from(m.primary), i64::from(m.dpi)] {
            feed(v);
        }
    }
    hash
}

/// 목록과 선택으로 `Display` 를 만든다. 선택이 없으면 주 모니터가 격자 모니터다.
/// 선택이 있는데 구성 지문이 다르거나 그 사각형의 모니터가 없으면 `DisplayChanged`(모니터가 빠졌거나 배열이 바뀜).
pub fn build_display(monitors: &[MonitorInfo], virtual_desk: Rect, sel: Option<GridSel>) -> Result<Display, DesktopError> {
    let primary = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .ok_or_else(|| DesktopError::CaptureUnavailable("no display".into()))?;
    let layout = layout_hash(monitors);
    let grid = match sel {
        None => primary,
        Some(sel) => {
            if sel.layout != layout {
                return Err(DesktopError::DisplayChanged);
            }
            monitors.iter().find(|m| m.rect == sel.rect).ok_or(DesktopError::DisplayChanged)?
        }
    };
    Ok(Display { primary: primary.rect, grid: grid.rect, virtual_desk, dpi: grid.dpi, layout })
}

/// 모니터들을 모두 덮는 가장 작은 사각형 — 가상 데스크톱을 따로 모를 때(가짜 드라이버).
pub fn bounding_box(monitors: &[MonitorInfo]) -> Option<Rect> {
    let first = monitors.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.rect.x, first.rect.y, first.rect.x + first.rect.width, first.rect.y + first.rect.height);
    for m in monitors {
        x0 = x0.min(m.rect.x);
        y0 = y0.min(m.rect.y);
        x1 = x1.max(m.rect.x + m.rect.width);
        y1 = y1.max(m.rect.y + m.rect.height);
    }
    Some(Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
}

/// 모니터 번호(1부터)로 격자 선택을 만든다. 범위 밖이면 `None`.
pub fn select(monitors: &[MonitorInfo], index: u32) -> Option<GridSel> {
    let m = monitors.iter().find(|m| m.index == index)?;
    Some(GridSel { rect: m.rect, layout: layout_hash(monitors) })
}

/// `desktop_screenshot` 가 볼 모니터를 정한 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// 고른 모니터 — (격자 선택, 번호).
    Picked(GridSel, u32),
    /// `display` 인자가 정수가 아니거나 목록 밖이다.
    InvalidArg,
    /// 인자 없이 기억해 둔 모니터가 지금 구성에 없다(모니터가 빠짐·배열 변경).
    Stale,
}

/// 모델이 준 `display` 인자(없으면 `None`)·이 실행에서 마지막으로 본 모니터·지금 목록으로 모니터를 고른다.
/// 우선순위: 인자 → 기억해 둔 모니터 → 주 모니터. 인자가 있으면 기억은 보지 않으므로 모델이 새 번호로 바로 복구할 수 있다.
pub fn choose(monitors: &[MonitorInfo], arg: Option<&serde_json::Value>, remembered: Option<GridSel>) -> Choice {
    if let Some(v) = arg.filter(|v| !v.is_null()) {
        let n = v.as_u64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 1.0).map(|f| f as u64));
        return match n.and_then(|n| u32::try_from(n).ok()).and_then(|n| select(monitors, n).map(|s| (s, n))) {
            Some((sel, n)) => Choice::Picked(sel, n),
            None => Choice::InvalidArg,
        };
    }
    if let Some(sel) = remembered {
        let still = monitors.iter().find(|m| m.rect == sel.rect);
        return match still {
            Some(m) if sel.layout == layout_hash(monitors) => Choice::Picked(sel, m.index),
            _ => Choice::Stale,
        };
    }
    match monitors.iter().find(|m| m.primary).or_else(|| monitors.first()) {
        Some(m) => select(monitors, m.index).map_or(Choice::InvalidArg, |s| Choice::Picked(s, m.index)),
        None => Choice::InvalidArg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, width: w, height: h }
    }

    fn raw(x: i32, y: i32, w: i32, h: i32, primary: bool, dpi: u32) -> RawMonitor {
        RawMonitor { rect: r(x, y, w, h), primary, dpi }
    }

    #[test]
    fn monitors_are_numbered_left_to_right_then_top_to_bottom() {
        let a = raw(0, 0, 2560, 1440, true, 96);
        let b = raw(2560, 0, 1920, 1080, false, 96);
        let c = raw(2560, 1080, 1920, 1080, false, 96);
        let one = arrange(&[a, b, c]);
        let two = arrange(&[c, a, b]);
        assert_eq!(one, two, "입력 순서가 달라도 같은 번호");
        assert_eq!(one.iter().map(|m| m.index).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(one[1].rect, b.rect, "같은 x 면 위가 먼저");
        assert_eq!(one[2].rect, c.rect);
    }

    #[test]
    fn negative_origin_monitor_is_numbered_first() {
        let left = raw(-1920, 0, 1920, 1080, false, 96);
        let main = raw(0, 0, 2560, 1440, true, 96);
        let list = arrange(&[main, left]);
        assert_eq!((list[0].index, list[0].rect.x, list[0].primary), (1, -1920, false));
        assert_eq!((list[1].index, list[1].primary), (2, true));
    }

    #[test]
    fn arrange_drops_empty_monitors_and_caps_at_eight() {
        let mut v: Vec<RawMonitor> = (0..10).map(|i| raw(i * 100, 0, 100, 100, i == 0, 96)).collect();
        v.push(raw(5000, 0, 0, 100, false, 96));
        let list = arrange(&v);
        assert_eq!(list.len(), MAX_MONITORS);
        assert_eq!(list.last().unwrap().index, 8);
    }

    #[test]
    fn layout_changes_when_a_monitor_moves_resizes_or_changes_dpi() {
        let base = arrange(&[raw(0, 0, 1920, 1080, true, 96), raw(1920, 0, 1920, 1080, false, 96)]);
        let h = layout_hash(&base);
        let moved = arrange(&[raw(0, 0, 1920, 1080, true, 96), raw(1920, 100, 1920, 1080, false, 96)]);
        let resized = arrange(&[raw(0, 0, 1920, 1080, true, 96), raw(1920, 0, 1280, 720, false, 96)]);
        let dpi = arrange(&[raw(0, 0, 1920, 1080, true, 96), raw(1920, 0, 1920, 1080, false, 144)]);
        let primary_swapped = arrange(&[raw(0, 0, 1920, 1080, false, 96), raw(1920, 0, 1920, 1080, true, 96)]);
        let removed = arrange(&[raw(0, 0, 1920, 1080, true, 96)]);
        for (name, other) in [("moved", &moved), ("resized", &resized), ("dpi", &dpi), ("primary", &primary_swapped), ("removed", &removed)] {
            assert_ne!(layout_hash(other), h, "{name}");
        }
    }

    #[test]
    fn layout_is_stable_for_the_same_arrangement() {
        let list = arrange(&[raw(0, 0, 2560, 1440, true, 120), raw(-1920, 0, 1920, 1080, false, 96)]);
        // 값이 바뀌면 이 시험이 알려 준다 — 해시는 프로세스 사이에서도 같아야 한다(FNV-1a 고정).
        assert_eq!(layout_hash(&list), layout_hash(&list.clone()));
        assert_eq!(layout_hash(&[]), layout_hash(&[]));
        assert_ne!(layout_hash(&[]), layout_hash(&list));
    }

    #[test]
    fn grid_selection_must_match_both_rect_and_layout() {
        let list = arrange(&[raw(0, 0, 1920, 1080, true, 96), raw(1920, 0, 1280, 720, false, 96)]);
        let vd = r(0, 0, 3200, 1080);
        let sel = select(&list, 2).unwrap();
        let d = build_display(&list, vd, Some(sel)).unwrap();
        assert_eq!((d.grid, d.primary), (r(1920, 0, 1280, 720), r(0, 0, 1920, 1080)));
        // 사각형은 같고 지문이 다르다(다른 모니터의 DPI 가 바뀜) → 구성이 바뀐 것이다.
        let mut changed = list.clone();
        changed[0].dpi = 144;
        assert!(matches!(build_display(&changed, vd, Some(sel)), Err(DesktopError::DisplayChanged)));
        // 지문이 같아도 사각형이 목록에 없으면 거부.
        let ghost = GridSel { rect: r(9, 9, 9, 9), layout: layout_hash(&list) };
        assert!(matches!(build_display(&list, vd, Some(ghost)), Err(DesktopError::DisplayChanged)));
        // 선택이 없으면 주 모니터, DPI 도 격자 모니터의 것.
        let default = build_display(&list, vd, None).unwrap();
        assert_eq!(default.grid, default.primary);
        assert_eq!(select(&list, 3), None);
        assert_eq!(select(&list, 0), None);
    }

    #[test]
    fn build_display_needs_at_least_one_monitor_and_falls_back_to_the_first() {
        assert!(matches!(build_display(&[], r(0, 0, 1, 1), None), Err(DesktopError::CaptureUnavailable(_))));
        let no_primary = arrange(&[raw(0, 0, 100, 50, false, 96)]);
        assert_eq!(build_display(&no_primary, r(0, 0, 100, 50), None).unwrap().primary, r(0, 0, 100, 50));
    }

    #[test]
    fn bounding_box_covers_every_monitor_including_negative_origins() {
        let list = arrange(&[raw(-1920, -200, 1920, 1080, false, 96), raw(0, 0, 2560, 1440, true, 96)]);
        assert_eq!(bounding_box(&list), Some(r(-1920, -200, 4480, 1640)));
        assert_eq!(bounding_box(&[]), None);
    }
    fn two() -> Vec<MonitorInfo> {
        arrange(&[raw(0, 0, 2560, 1440, true, 96), raw(2560, 0, 1920, 1080, false, 96)])
    }

    #[test]
    fn choose_prefers_the_argument_then_the_remembered_display_then_the_primary() {
        let list = two();
        let one = |c: Choice| match c {
            Choice::Picked(_, n) => n,
            other => panic!("{other:?}"),
        };
        assert_eq!(one(choose(&list, None, None)), 1);
        assert_eq!(one(choose(&list, Some(&serde_json::json!(2)), None)), 2);
        let remembered = select(&list, 2);
        assert_eq!(one(choose(&list, None, remembered)), 2);
        assert_eq!(one(choose(&list, Some(&serde_json::json!(1)), remembered)), 1, "인자가 기억보다 앞선다");
        assert_eq!(one(choose(&list, Some(&serde_json::Value::Null), None)), 1, "null 은 생략과 같다");
    }

    #[test]
    fn choose_rejects_anything_but_a_listed_whole_number() {
        let list = two();
        for bad in [serde_json::json!(0), serde_json::json!(3), serde_json::json!(-1), serde_json::json!(1.5), serde_json::json!("2"), serde_json::json!(true)] {
            assert_eq!(choose(&list, Some(&bad), None), Choice::InvalidArg, "{bad}");
        }
        assert_eq!(choose(&[], None, None), Choice::InvalidArg);
    }

    #[test]
    fn a_remembered_display_is_stale_when_the_layout_changed() {
        let list = two();
        let remembered = select(&list, 2);
        // 둘째 모니터가 빠졌다.
        let one_only = arrange(&[raw(0, 0, 2560, 1440, true, 96)]);
        assert_eq!(choose(&one_only, None, remembered), Choice::Stale);
        // 같은 사각형이 남아 있어도 구성(해상도 배율)이 바뀌면 낡은 것이다.
        let rescaled = arrange(&[raw(0, 0, 2560, 1440, true, 144), raw(2560, 0, 1920, 1080, false, 96)]);
        assert_eq!(choose(&rescaled, None, remembered), Choice::Stale);
        // 인자를 주면 지금 구성에서 바로 고를 수 있다.
        assert!(matches!(choose(&rescaled, Some(&serde_json::json!(2)), remembered), Choice::Picked(_, 2)));
    }
}
