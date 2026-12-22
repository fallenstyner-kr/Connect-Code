//! Hyprland — `hyprctl`·`grim`. **실기에서 돌리지 않았다.** 전역 키 감시 방법이 없어 비상 정지를
//! 볼 수 없으므로 **입력은 보내지 않고 화면 읽기만** 한다.
use super::common;
use crate::desktop::contract::KnownApp;
use crate::desktop::driver::*;
use crate::desktop::interrupt::InterruptBus;
use crate::desktop::monitors::{self, RawMonitor};
use serde_json::Value;

pub struct HyprlandDriver {
    grid: Option<GridSel>,
    started: std::time::Instant,
}

/// 모니터 하나 — `rect` 의 원점은 논리 좌표, 크기는 물리 픽셀.
#[derive(Debug, Clone, PartialEq)]
struct Output {
    name: String,
    rect: Rect,
    scale: f64,
    focused: bool,
}

fn int(v: &Value) -> i32 {
    v.as_i64().unwrap_or(0) as i32
}

fn parse_monitors(json: &str) -> Vec<Output> {
    let list: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    list.iter()
        .map(|m| Output {
            name: m["name"].as_str().unwrap_or_default().to_string(),
            rect: Rect { x: int(&m["x"]), y: int(&m["y"]), width: int(&m["width"]), height: int(&m["height"]) },
            scale: m["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0),
            focused: m["focused"].as_bool().unwrap_or(false),
        })
        .collect()
}

/// `hyprctl activewindow -j` / `clients -j` 의 창 하나와 논리 좌표 사각형.
fn parse_window(v: &Value) -> Option<(WindowRef, Rect)> {
    let address = isize::from_str_radix(v["address"].as_str()?.trim_start_matches("0x"), 16).ok()?;
    let window = WindowRef {
        hwnd: address,
        pid: u32::try_from(v["pid"].as_i64()?).ok()?,
        exe: v["class"].as_str().unwrap_or_default().to_string(),
        title: v["title"].as_str().unwrap_or_default().to_string(),
    };
    let rect = Rect { x: int(&v["at"][0]), y: int(&v["at"][1]), width: int(&v["size"][0]), height: int(&v["size"][1]) };
    Some((window, rect))
}

/// 논리 좌표를 그 모니터의 물리 좌표로(원점은 그대로).
fn physical(outputs: &[Output], x: i32, y: i32) -> (Point, f64) {
    let on = outputs.iter().find(|o| {
        let (w, h) = ((f64::from(o.rect.width) / o.scale) as i32, (f64::from(o.rect.height) / o.scale) as i32);
        x >= o.rect.x && y >= o.rect.y && x < o.rect.x + w && y < o.rect.y + h
    });
    let Some(o) = on else { return (Point { x, y }, 1.0) };
    let scaled = |v: i32, origin: i32| origin + (f64::from(v - origin) * o.scale).round() as i32;
    (Point { x: scaled(x, o.rect.x), y: scaled(y, o.rect.y) }, o.scale)
}

fn hyprctl(args: &[&str]) -> Result<String, DesktopError> {
    common::text("hyprctl", args)
}

fn outputs() -> Result<Vec<Output>, DesktopError> {
    let list = parse_monitors(&hyprctl(&["monitors", "-j"])?);
    if list.is_empty() {
        return Err(DesktopError::CaptureUnavailable("no display".into()));
    }
    Ok(list)
}

/// 보이는 창들 — 물리 좌표. 지금 보이지 않는 작업 공간의 창은 뺀다.
fn windows(outputs: &[Output]) -> Vec<(WindowRef, Rect)> {
    let list: Vec<Value> = hyprctl(&["clients", "-j"]).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let shown: Vec<i64> = hyprctl(&["monitors", "-j"])
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m["activeWorkspace"]["id"].as_i64())
        .collect();
    list.iter()
        .filter(|v| v["hidden"].as_bool() != Some(true) && v["mapped"].as_bool() != Some(false))
        .filter(|v| v["workspace"]["id"].as_i64().is_none_or(|id| shown.contains(&id)))
        .filter_map(parse_window)
        .map(|(w, r)| {
            let (at, scale) = physical(outputs, r.x, r.y);
            let size = |v: i32| (f64::from(v) * scale).round() as i32;
            (w, Rect { x: at.x, y: at.y, width: size(r.width), height: size(r.height) })
        })
        .collect()
}

impl HyprlandDriver {
    pub fn new(grid: Option<GridSel>) -> Self {
        HyprlandDriver { grid, started: std::time::Instant::now() }
    }

    fn list(outputs: &[Output]) -> Vec<MonitorInfo> {
        let raw: Vec<RawMonitor> = outputs
            .iter()
            .map(|o| RawMonitor { rect: o.rect, primary: o.focused, dpi: (96.0 * o.scale) as u32 })
            .collect();
        monitors::arrange(&raw)
    }
}

fn read_only() -> DesktopError {
    DesktopError::Os("input is not supported on Hyprland: there is no way to watch for the emergency stop key".into())
}

impl DesktopDriver for HyprlandDriver {
    fn display(&self) -> Result<Display, DesktopError> {
        let list = Self::list(&outputs()?);
        let desk = monitors::bounding_box(&list).ok_or_else(|| DesktopError::CaptureUnavailable("no display".into()))?;
        monitors::build_display(&list, desk, self.grid)
    }
    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        Ok(Self::list(&outputs()?))
    }
    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        let wanted = match region {
            Some(r) => r,
            None => self.display()?.grid,
        };
        let output = outputs()?
            .into_iter()
            .find(|o| {
                wanted.x >= o.rect.x
                    && wanted.y >= o.rect.y
                    && wanted.x < o.rect.x + o.rect.width
                    && wanted.y < o.rect.y + o.rect.height
            })
            .ok_or(DesktopError::DisplayChanged)?;
        let frame = common::parse_ppm(&common::run("grim", &["-t", "ppm", "-o", &output.name, "-"])?)
            .ok_or_else(|| DesktopError::CaptureUnavailable("unsupported screen format".into()))?;
        common::crop(frame, output.rect, region)
    }
    fn cursor(&self) -> Result<Point, DesktopError> {
        let v: Value = serde_json::from_str(&hyprctl(&["cursorpos", "-j"])?)
            .map_err(|_| DesktopError::Os("could not read the cursor".into()))?;
        Ok(physical(&outputs()?, int(&v["x"]), int(&v["y"])).0)
    }
    fn foreground(&self) -> Option<WindowRef> {
        let v: Value = serde_json::from_str(&hyprctl(&["activewindow", "-j"]).ok()?).ok()?;
        parse_window(&v).map(|(w, _)| w)
    }
    fn focused_control(&self, window: &WindowRef) -> Option<FocusRef> {
        Some(FocusRef { hwnd: window.hwnd })
    }
    fn window_at(&self, p: Point) -> Option<WindowRef> {
        windows(&outputs().ok()?)
            .into_iter()
            .find(|(_, r)| p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height)
            .map(|(w, _)| w)
    }
    fn integrity(&self, window: &WindowRef) -> Integrity {
        common::integrity_of(window.pid)
    }
    fn is_own_window(&self, window: &WindowRef) -> bool {
        common::is_own(window.pid, &window.exe)
    }
    fn own_window_rects(&self) -> Vec<Rect> {
        let Ok(outputs) = outputs() else { return Vec::new() };
        windows(&outputs).into_iter().filter(|(w, _)| self.is_own_window(w)).map(|(_, r)| r).collect()
    }
    fn input_state(&self) -> InputState {
        InputState::default()
    }
    fn move_to(&self, _: Point) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn click(&self, _: Button, _: u8) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn wheel(&self, _: i32) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn key_down(&self, _: Key) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn key_up(&self, _: Key) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn type_char(&self, _: &TypeUnit) -> Result<(), DesktopError> {
        Err(read_only())
    }
    fn open(&self, _: KnownApp) -> Result<OpenResult, DesktopError> {
        Err(read_only())
    }
    fn start_input_monitor(&self, _: std::sync::Arc<InterruptBus>) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        Err(read_only())
    }
    fn pause(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_and_window_json_is_read_and_scaled() {
        let outputs = parse_monitors(r#"[{"name":"DP-1","x":0,"y":0,"width":3840,"height":2160,"scale":2.0,"focused":true}]"#);
        assert_eq!(outputs[0].rect, Rect { x: 0, y: 0, width: 3840, height: 2160 });
        assert_eq!(physical(&outputs, 100, 50), (Point { x: 200, y: 100 }, 2.0));
        assert_eq!(physical(&outputs, 5000, 0).1, 1.0);
        let v: Value =
            serde_json::from_str(r#"{"address":"0x1f","pid":7,"class":"kitty","title":"t","at":[1,2],"size":[3,4]}"#).unwrap();
        let (window, rect) = parse_window(&v).unwrap();
        assert_eq!((window.hwnd, window.pid, rect.width), (31, 7, 3));
        assert!(parse_window(&Value::Null).is_none() && parse_monitors("oops").is_empty());
    }

    #[test]
    fn no_input_and_no_emergency_stop_monitor() {
        let driver = HyprlandDriver::new(None);
        assert!(driver.click(Button::Left, 1).is_err());
        assert!(driver.start_input_monitor(Default::default()).is_err());
    }
}
