//! 번호 선택(plan_skydive P4-2) — `/numbers` 로 앞 앱의 컨트롤에 번호를 띄우고 `/click N` 으로 고른다. 모델을 거치지 않는다.
//! opensky `app/controls/numbers.js` 의 `layout` 에 대응한다. 순수 규칙만 둔다.
use super::driver::{GridSel, Point, Rect, WindowRef};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const MAX_NUMBERS: usize = 48;
pub const LIFETIME: Duration = Duration::from_secs(20);
/// 이 안에 다른 번호가 있으면 겹친 것으로 본다(가로, 세로).
const NEAR: (i32, i32) = (33, 32);
/// 번호 동그라미의 반지름 — 화면 밖으로 잘리지 않게 안으로 민다.
const RADIUS: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Show,
    Click(u32),
    Off,
    /// 명령 이름은 맞지만 인자가 틀렸다 — 추측하지 않고 사용법을 알린다.
    Usage,
}

/// 지시가 번호 명령이면 그 뜻. 아니면 `None`(모델로 간다).
pub fn command(prompt: &str) -> Option<Command> {
    let mut words = prompt.split_whitespace();
    let name = words.next()?.to_ascii_lowercase();
    let arg = words.next();
    let extra = words.next().is_some();
    match name.as_str() {
        "/numbers" => Some(match arg {
            None => Command::Show,
            Some(a) if a.eq_ignore_ascii_case("off") && !extra => Command::Off,
            _ => Command::Usage,
        }),
        "/click" => Some(match arg.filter(|a| !extra && a.bytes().all(|b| b.is_ascii_digit())).and_then(|a| a.parse().ok()) {
            Some(n) => Command::Click(n),
            None => Command::Usage,
        }),
        _ => None,
    }
}

/// 화면에 띄운 번호 하나 — 번호는 `layout` 결과의 순서(1부터)다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub badge: Point,
    pub target: Rect,
}

fn center(r: &Rect) -> Point {
    Point { x: r.x + r.width / 2, y: r.y + r.height / 2 }
}

fn contains(r: &Rect, p: Point) -> bool {
    p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
}

/// 컨트롤 사각형들에 번호 자리를 정한다. 위→아래, 왼쪽→오른쪽 순서. 왼쪽 옆 → 왼쪽 위 모서리 → 오른쪽 옆 순으로 빈 자리를
/// 찾고, 모두 다른 번호와 겹치면 그 컨트롤은 번호 없이 둔다.
pub fn layout(controls: &[Rect], screen: &Rect) -> Vec<Placed> {
    let mut items: Vec<Rect> = controls.iter().copied().filter(|r| r.width > 0 && r.height > 0 && contains(screen, center(r))).collect();
    items.sort_by_key(|r| (r.y, r.x, r.width, r.height));
    items.dedup();
    let clamp = |v: i32, origin: i32, size: i32| v.max(origin + RADIUS).min(origin + size - RADIUS);
    let mut placed: Vec<Placed> = Vec::new();
    for item in &items {
        if placed.len() == MAX_NUMBERS {
            break;
        }
        let c = center(item);
        let candidates = [
            (Point { x: item.x - RADIUS - 1, y: c.y }, true),
            (Point { x: item.x, y: item.y }, false),
            (Point { x: item.x + item.width + RADIUS + 1, y: c.y }, true),
        ];
        let spot = candidates.into_iter().find_map(|(p, beside)| {
            let p = Point { x: clamp(p.x, screen.x, screen.width), y: clamp(p.y, screen.y, screen.height) };
            let crowded = placed.iter().any(|o| (o.badge.x - p.x).abs() < NEAR.0 && (o.badge.y - p.y).abs() < NEAR.1);
            // 옆 자리가 다른 컨트롤 위라면 어느 것의 번호인지 헷갈린다.
            let covers = beside && items.iter().any(|other| other != item && contains(other, p));
            (!crowded && !covers).then_some(p)
        });
        if let Some(badge) = spot {
            placed.push(Placed { badge, target: *item });
        }
    }
    placed
}

/// 덧씌움 창에 그릴 표시.
pub fn marks(placed: &[Placed]) -> Vec<Value> {
    placed
        .iter()
        .enumerate()
        .map(|(i, p)| json!({ "kind": "number", "x": p.badge.x, "y": p.badge.y, "w": 0, "h": 0, "text": (i + 1).to_string() }))
        .collect()
}

/// 띄워 둔 번호 — 메모리에만 있다.
#[derive(Debug, Clone)]
pub struct Shown {
    pub window: WindowRef,
    pub targets: Vec<Rect>,
    pub grid: Option<GridSel>,
    pub at: Instant,
}

impl Shown {
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) > LIFETIME
    }

    /// 번호(1부터)의 컨트롤. 없는 번호는 `None` — 가까운 번호로 바꾸지 않는다.
    pub fn target(&self, number: u32) -> Option<Rect> {
        self.targets.get((number as usize).checked_sub(1)?).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn only_exact_commands_are_taken_from_the_model() {
        assert_eq!(command(" /numbers "), Some(Command::Show));
        assert_eq!(command("/NUMBERS off"), Some(Command::Off));
        assert_eq!(command("/click 3"), Some(Command::Click(3)));
        for bad in ["/numbers 3", "/numbers off now", "/click", "/click three", "/click 3번", "/click -1", "/click 3 4", "/click 99999999999"] {
            assert_eq!(command(bad), Some(Command::Usage), "{bad}");
        }
        for other in ["click 3", "/numbersx", "/clicked 1", "please /click 3", ""] {
            assert_eq!(command(other), None, "{other}");
        }
    }

    #[test]
    fn numbers_go_beside_controls_in_reading_order_without_overlapping() {
        let screen = r(0, 0, 1000, 600);
        let placed = layout(&[r(100, 200, 80, 30), r(100, 100, 80, 30), r(100, 100, 80, 30), r(2000, 0, 10, 10)], &screen);
        assert_eq!(placed.len(), 2, "같은 사각형은 한 번, 화면 밖은 제외");
        assert_eq!(placed[0].target.y, 100, "위에 있는 것이 1번");
        assert_eq!(placed[0].badge, Point { x: 83, y: 115 });
        for (i, a) in placed.iter().enumerate() {
            for b in &placed[i + 1..] {
                assert!((a.badge.x - b.badge.x).abs() >= 33 || (a.badge.y - b.badge.y).abs() >= 32);
            }
        }
    }

    #[test]
    fn a_left_edge_control_stays_on_screen_and_crowding_drops_numbers() {
        let screen = r(-1920, 0, 1920, 1080);
        let edge = layout(&[r(-1920, 0, 40, 20)], &screen);
        assert!(edge[0].badge.x >= -1904 && edge[0].badge.y >= 16);
        // 같은 자리에 몰린 작은 컨트롤 — 자리가 없으면 번호를 주지 않는다.
        let crowd: Vec<Rect> = (0..20).map(|i| r(-1000 + i, 500, 4, 4)).collect();
        assert!(layout(&crowd, &screen).len() < 6);
    }

    #[test]
    fn there_are_never_more_than_48_numbers_and_unknown_ones_are_not_guessed() {
        let many: Vec<Rect> = (0..100).map(|i| r(100 + (i % 10) * 120, 100 + (i / 10) * 60, 50, 20)).collect();
        let placed = layout(&many, &r(0, 0, 1920, 1080));
        assert_eq!(placed.len(), MAX_NUMBERS);
        let window = WindowRef { hwnd: 1, pid: 1, exe: String::new(), title: String::new() };
        let shown = Shown { window, targets: placed.iter().map(|p| p.target).collect(), grid: None, at: Instant::now() };
        assert_eq!(shown.target(1), Some(placed[0].target));
        assert_eq!(shown.target(0), None);
        assert_eq!(shown.target(49), None);
        assert!(!shown.expired(shown.at + Duration::from_secs(19)));
        assert!(shown.expired(shown.at + Duration::from_secs(21)));
        assert_eq!(marks(&placed[..2])[1]["text"], "2");
    }
}
