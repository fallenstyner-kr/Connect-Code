//! 화면이 시간에 따라 어떻게 바뀌는지(P4-10) — 변화 감지 · 가라앉을 때까지 기다리기 · 연속 화면 모으기.
//! 순수 규칙이다. 캡처·시계는 호출하는 쪽이 넘긴다. 프레임은 메모리에만 있다.
use super::driver::{Frame, Rect};

/// 비교 격자의 최대 칸 수 — 1280px 화면에서 5px 마다 한 점이라 글자 하나도 걸린다.
const COLS: usize = 256;
const ROWS: usize = 160;
/// 밝기 차이가 이보다 크면 바뀐 칸.
const LUMA_THRESHOLD: u32 = 6;
/// 크롭 둘레 여백(px).
const PADDING: i32 = 24;

/// 두 프레임의 바뀐 부분.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// 프레임 좌표(px).
    pub rect: Rect,
    /// 바뀐 영역 상자가 화면에서 차지하는 비율.
    pub fraction: f32,
}

fn luma(frame: &Frame, x: usize, y: usize) -> u32 {
    let i = (y * frame.width as usize + x) * 4;
    frame.bgra.get(i..i + 3).map_or(0, |p| (u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8)
}

/// 눈에 띄게 바뀐 영역. 없거나 깜박이는 캐럿뿐이면 `None`. 크기가 다르면 전체.
pub fn changed_region(before: &Frame, after: &Frame) -> Option<Change> {
    let (w, h) = (after.width as usize, after.height as usize);
    let all = Change { rect: Rect { x: 0, y: 0, width: w as i32, height: h as i32 }, fraction: 1.0 };
    if (before.width, before.height) != (after.width, after.height) {
        return Some(all);
    }
    if w == 0 || h == 0 {
        return None;
    }
    let (cols, rows) = (COLS.min(w), ROWS.min(h));
    let (mut count, mut x0, mut y0, mut x1, mut y1) = (0usize, cols, rows, 0usize, 0usize);
    for row in 0..rows {
        let y = (2 * row + 1) * h / (2 * rows);
        for col in 0..cols {
            let x = (2 * col + 1) * w / (2 * cols);
            if luma(before, x, y).abs_diff(luma(after, x, y)) > LUMA_THRESHOLD {
                count += 1;
                (x0, y0, x1, y1) = (x0.min(col), y0.min(row), x1.max(col + 1), y1.max(row + 1));
            }
        }
    }
    // 한 칸 폭의 짧은 세로줄은 커서 깜박임이다.
    if count == 0 || (count <= 3 && x1 - x0 == 1 && w > COLS) {
        return None;
    }
    let (left, top) = ((x0 * w / cols) as i32, (y0 * h / rows) as i32);
    let rect = Rect { x: left, y: top, width: (x1 * w / cols) as i32 - left, height: (y1 * h / rows) as i32 - top };
    let fraction = (rect.width as f32 * rect.height as f32) / (w as f32 * h as f32);
    Some(Change { rect, fraction })
}

/// 둘레 여백을 더해 프레임 안으로 자른다.
pub fn padded(rect: Rect, width: u32, height: u32) -> Rect {
    let x = (rect.x - PADDING).max(0);
    let y = (rect.y - PADDING).max(0);
    let right = (rect.x + rect.width + PADDING).min(width as i32);
    let bottom = (rect.y + rect.height + PADDING).min(height as i32);
    Rect { x, y, width: (right - x).max(1), height: (bottom - y).max(1) }
}

/// 프레임의 한 부분.
pub fn cut(frame: &Frame, rect: Rect) -> Frame {
    let region = Rect { x: 0, y: 0, width: frame.width as i32, height: frame.height as i32 };
    let bgra = super::background::crop(frame, region, rect);
    Frame { width: rect.width as u32, height: rect.height as u32, bgra }
}

/// 클릭 지점 둘레가 모델이 본 화면과 달라졌는가 — 픽셀의 30% 넘게 다르면 다른 것이 그 자리에 있다고 본다.
pub fn looks_different(seen: &[u8], now: &[u8]) -> bool {
    if seen.len() != now.len() {
        return true;
    }
    let total = seen.len() / 4;
    let differing = seen
        .chunks_exact(4)
        .zip(now.chunks_exact(4))
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).map(|(p, q)| u32::from(p.abs_diff(*q))).sum::<u32>() > 24)
        .count();
    total > 0 && differing * 10 > total * 3
}

/// 화면이 가라앉을 때까지 기다리며 마지막 화면을 돌려준다 — 바뀌고 나서 그대로면 바로, 안 바뀌면 300ms,
/// 계속 바뀌면 900ms. 읽지 못하면 `None`.
pub fn settled(
    before: Option<&Frame>,
    mut capture: impl FnMut() -> Option<Frame>,
    mut pause: impl FnMut(u64),
    cancel: impl Fn() -> bool,
) -> Option<Frame> {
    const STEP: u64 = 60;
    pause(STEP);
    let mut last = capture()?;
    let mut waited = STEP;
    while !cancel() && waited < 900 {
        let changed = before.is_some_and(|b| changed_region(b, &last).is_some());
        if !changed && waited >= 300 {
            break;
        }
        pause(STEP);
        waited += STEP;
        let Some(next) = capture() else { break };
        let still = changed_region(&last, &next).is_none();
        last = next;
        if changed && still {
            break;
        }
    }
    Some(last)
}

/// `desktop_watch` 의 인자 — 범위를 벗어난 값은 끝값으로 당긴다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub duration_ms: u64,
    pub interval_ms: u64,
    pub max_frames: usize,
    pub stable_ms: Option<u64>,
}

impl Params {
    pub fn from_input(input: &serde_json::Value) -> Self {
        let number = |key: &str, default: f64, low: f64, high: f64| input[key].as_f64().unwrap_or(default).clamp(low, high);
        Params {
            duration_ms: number("duration_ms", 1500.0, 300.0, 5000.0) as u64,
            interval_ms: (1000.0 / number("fps", 2.0, 1.0, 6.0)) as u64,
            max_frames: number("max_frames", 4.0, 2.0, 6.0) as usize,
            stable_ms: input["stop_on_stable_ms"].as_f64().map(|v| v.clamp(200.0, 2000.0) as u64),
        }
    }
}

/// 모은 화면 한 장.
pub struct Shot {
    pub at_ms: u64,
    pub frame: Frame,
    /// 앞 장에서 바뀐 부분. 첫 장은 `None`.
    pub change: Option<Change>,
}

/// 정해진 시간 동안 **바뀐** 화면을 시간순으로 모은다. 첫 장은 항상, 마지막 장은 마지막으로 바뀐 화면이다.
/// 첫 장을 찍은 뒤에 읽지 못하면 거기서 끝내고 모은 것을 돌려준다.
pub fn collect<E>(
    params: Params,
    mut capture: impl FnMut() -> Result<Frame, E>,
    mut pause: impl FnMut(u64),
    now_ms: impl Fn() -> u64,
    cancel: impl Fn() -> bool,
) -> Result<Vec<Shot>, E> {
    let start = now_ms();
    let mut shots = vec![Shot { at_ms: 0, frame: capture()?, change: None }];
    let mut changed_at = 0;
    while !cancel() {
        let elapsed = now_ms().saturating_sub(start);
        if elapsed >= params.duration_ms || params.stable_ms.is_some_and(|s| elapsed.saturating_sub(changed_at) >= s) {
            break;
        }
        pause(params.interval_ms.min(params.duration_ms - elapsed));
        if cancel() {
            break;
        }
        let Ok(frame) = capture() else { break };
        let at_ms = now_ms().saturating_sub(start);
        let Some(change) = shots.last().and_then(|last| changed_region(&last.frame, &frame)) else { continue };
        changed_at = at_ms;
        if shots.len() < params.max_frames {
            shots.push(Shot { at_ms, frame, change: Some(change) });
        } else if let Some([before, last]) = shots.last_chunk_mut::<2>() {
            // 가득 찼다 — 마지막 칸을 가장 새 화면으로 바꾼다.
            let change = changed_region(&before.frame, &frame);
            *last = Shot { at_ms, frame, change };
        }
    }
    Ok(shots)
}

/// 전체 대신 바뀐 부분만 보낼 장인가 — 처음과 마지막 장은 늘 전체다.
pub fn crop_of(shots: &[Shot], index: usize, delta_crop: bool) -> Option<Rect> {
    if !delta_crop || index == 0 || index + 1 >= shots.len() {
        return None;
    }
    let shot = &shots[index];
    let change = shot.change.filter(|c| c.fraction < 0.30)?;
    Some(padded(change.rect, shot.frame.width, shot.frame.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn frame(w: u32, h: u32, boxes: &[(Rect, u8)]) -> Frame {
        let mut bgra = vec![10u8; w as usize * h as usize * 4];
        for (r, value) in boxes {
            for y in r.y..r.y + r.height {
                for x in r.x..r.x + r.width {
                    let i = (y as usize * w as usize + x as usize) * 4;
                    bgra[i..i + 3].fill(*value);
                }
            }
        }
        Frame { width: w, height: h, bgra }
    }

    const fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn one_character_is_seen_but_a_caret_is_not() {
        let empty = frame(1280, 720, &[]);
        let typed = frame(1280, 720, &[(rect(100, 100, 8, 14), 250)]);
        let change = changed_region(&empty, &typed).expect("글자 하나");
        assert!(change.rect.x <= 105 && change.rect.x + change.rect.width >= 103 && change.fraction < 0.01, "{change:?}");
        assert_eq!(changed_region(&empty, &empty), None);
        let caret = frame(1280, 720, &[(rect(102, 100, 1, 14), 250)]);
        assert_eq!(changed_region(&empty, &caret), None, "커서 깜박임");
        assert_eq!(changed_region(&empty, &frame(640, 360, &[])).map(|c| c.fraction), Some(1.0), "크기가 바뀜");
    }

    #[test]
    fn padded_and_cut_stay_inside_the_frame() {
        let f = frame(100, 50, &[(rect(90, 0, 10, 10), 200)]);
        let r = padded(rect(90, 0, 10, 10), 100, 50);
        assert_eq!(r, rect(66, 0, 34, 34));
        let part = cut(&f, r);
        assert_eq!((part.width, part.height, part.bgra.len()), (34, 34, 34 * 34 * 4));
        assert_eq!(part.bgra[(24 * 4) as usize], 200);
    }

    #[test]
    fn a_click_area_is_different_only_when_much_of_it_changed() {
        let seen = [10u8; 400];
        let mut now = seen;
        now[..80].fill(200); // 20%
        assert!(!looks_different(&seen, &now));
        now[..160].fill(200); // 40%
        assert!(looks_different(&seen, &now));
    }

    /// 읽을 때마다 다음 화면을 주는 가짜 화면과 시계.
    fn run(params: Params, frames: &[Frame]) -> (Vec<Shot>, u64) {
        let now = Cell::new(0u64);
        let mut next = 0;
        let shots = collect(
            params,
            || {
                let f = frames[next.min(frames.len() - 1)].clone();
                next += 1;
                Ok::<_, ()>(f)
            },
            |ms| now.set(now.get() + ms),
            || now.get(),
            || false,
        )
        .unwrap();
        (shots, now.get())
    }

    #[test]
    fn only_changes_are_kept_and_the_latest_replaces_the_last_slot() {
        let at = |x| frame(640, 360, &[(rect(x, 10, 40, 40), 250)]);
        let params = Params { duration_ms: 3000, interval_ms: 500, max_frames: 3, stable_ms: None };
        let (shots, elapsed) = run(params, &[at(0), at(0), at(100), at(200), at(300), at(300), at(300)]);
        assert_eq!(elapsed, 3000);
        assert_eq!(shots.iter().map(|s| s.at_ms).collect::<Vec<_>>(), [0, 1000, 2000], "{}", shots.len());
        assert_eq!(shots[2].frame.bgra, at(300).bgra);
        assert!(crop_of(&shots, 1, true).is_some() && crop_of(&shots, 0, true).is_none() && crop_of(&shots, 2, true).is_none());
        assert!(crop_of(&shots, 1, false).is_none());
        // 조용해지면 일찍 끝낸다.
        let quiet = Params { stable_ms: Some(1000), ..params };
        let (shots, elapsed) = run(quiet, &[at(0)]);
        assert_eq!((shots.len(), elapsed), (1, 1000));
    }

    #[test]
    fn settled_returns_soon_after_the_change_holds_still() {
        let idle = frame(64, 32, &[]);
        let done = frame(64, 32, &[(rect(0, 0, 32, 32), 250)]);
        let waited = Cell::new(0u64);
        let out = settled(Some(&idle), || Some(done.clone()), |ms| waited.set(waited.get() + ms), || false).unwrap();
        assert_eq!((out.bgra == done.bgra, waited.get()), (true, 120));
        waited.set(0);
        settled(Some(&idle), || Some(idle.clone()), |ms| waited.set(waited.get() + ms), || false).unwrap();
        assert_eq!(waited.get(), 300, "안 바뀌면 예전만큼 기다린다");
    }

    #[test]
    fn params_are_clamped() {
        let p = Params::from_input(&serde_json::json!({ "duration_ms": 99999, "fps": 0, "max_frames": 50, "stop_on_stable_ms": 1 }));
        assert_eq!(p, Params { duration_ms: 5000, interval_ms: 1000, max_frames: 6, stable_ms: Some(200) });
        assert_eq!(Params::from_input(&serde_json::json!({})).max_frames, 4);
    }
}
