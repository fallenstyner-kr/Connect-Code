//! X11 — `xdotool`·`xprop`·`xwd`·`xinput` 을 부른다. **실기에서 돌리지 않았다.**
//! UI Automation 에 해당하는 것이 없어 컨트롤 이름·번호 선택·백그라운드 모드는 없다.
use super::common;
use crate::desktop::contract::{Folder, KnownApp};
use crate::desktop::driver::*;
use crate::desktop::interrupt::{Input, InterruptBus, VK_ESCAPE};
use crate::desktop::monitors::{self, RawMonitor};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct X11Driver {
    grid: Option<GridSel>,
    started: std::time::Instant,
}

/// `이름=값` 줄에서 값.
fn value(text: &str, name: &str) -> Option<i32> {
    text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')?.trim().parse().ok())
}

/// `xdotool getwindowgeometry --shell` 의 출력.
fn parse_geometry(text: &str) -> Option<Rect> {
    Some(Rect { x: value(text, "X")?, y: value(text, "Y")?, width: value(text, "WIDTH")?, height: value(text, "HEIGHT")? })
}

/// `xprop -id N _NET_WM_PID WM_CLASS _NET_WM_STATE _NET_WM_WINDOW_TYPE` 에서 필요한 것.
#[derive(Debug, Default, PartialEq)]
struct Props {
    pid: u32,
    class: String,
    hidden: bool,
    shell: bool,
}

fn parse_props(text: &str) -> Props {
    let mut props = Props::default();
    for line in text.lines() {
        if line.starts_with("_NET_WM_PID(") {
            props.pid = line.rsplit('=').next().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        } else if line.starts_with("WM_CLASS(") {
            props.class = line.rsplit('"').nth(1).unwrap_or_default().to_string();
        } else if line.starts_with("_NET_WM_STATE(") {
            props.hidden = line.contains("_NET_WM_STATE_HIDDEN");
        } else if line.starts_with("_NET_WM_WINDOW_TYPE(") {
            props.shell = line.contains("_TYPE_DESKTOP") || line.contains("_TYPE_DOCK");
        }
    }
    props
}

/// `xprop -root _NET_CLIENT_LIST_STACKING` — 뒤에서 앞 순서를 앞에서 뒤로 돌려준다.
fn parse_stacking(text: &str) -> Vec<isize> {
    let list = text.split('#').nth(1).unwrap_or_default();
    let mut ids: Vec<isize> =
        list.split(',').filter_map(|v| isize::from_str_radix(v.trim().strip_prefix("0x")?, 16).ok()).collect();
    ids.reverse();
    ids
}

/// X 키코드(evdev) → 가상 키. 모르는 키도 "눌림"으로는 세야 하므로 빈 번호를 쓴다.
fn vk_of_keycode(code: u32) -> u8 {
    match code {
        9 => VK_ESCAPE as u8,
        50 | 62 => 0x10,
        37 | 105 => 0x11,
        64 | 108 => 0x12,
        133 | 134 => 0x5B,
        _ => 0xE8,
    }
}

/// `xinput query-state` 에서 눌린 키·버튼의 번호.
fn parse_down(text: &str, kind: &str) -> Vec<u32> {
    text.split_whitespace()
        .filter_map(|t| t.strip_prefix(kind)?.strip_prefix('[')?.strip_suffix("]=down")?.parse().ok())
        .collect()
}

/// `xinput list` 에서 XTEST(프로그램이 만든 입력) 장치 번호.
fn parse_xtest_ids(text: &str) -> Vec<u32> {
    text.lines()
        .filter(|l| l.contains("XTEST"))
        .filter_map(|l| l.split("id=").nth(1)?.split_whitespace().next()?.parse().ok())
        .collect()
}

/// `xinput test-xi2 --root` 출력을 한 줄씩 넣으면 사건이 완성될 때 `(입력, 우리가 만든 것)`.
#[derive(Default)]
struct Xi2 {
    kind: &'static str,
    ours: bool,
}

impl Xi2 {
    fn line(&mut self, line: &str, xtest: &[u32]) -> Option<(Input, bool)> {
        let line = line.trim();
        if line.starts_with("EVENT type") {
            self.kind = ["RawKeyPress", "RawKeyRelease", "RawButtonPress"]
                .into_iter()
                .find(|k| line.contains(&format!("({k})")))
                .unwrap_or("");
            self.ours = false;
        } else if let Some(device) = line.strip_prefix("device:") {
            // `device: 3 (11)` — 괄호 안이 실제 장치.
            let source = device.split('(').nth(1).and_then(|s| s.trim_end_matches(')').trim().parse().ok());
            self.ours = source.is_some_and(|id: u32| xtest.contains(&id));
        } else if let Some(detail) = line.strip_prefix("detail:") {
            let detail: u32 = detail.trim().parse().ok()?;
            let input = match std::mem::take(&mut self.kind) {
                "RawKeyPress" => Input::Key { vk: u32::from(vk_of_keycode(detail)), down: true },
                "RawKeyRelease" => Input::Key { vk: u32::from(vk_of_keycode(detail)), down: false },
                // 4~7 은 휠.
                "RawButtonPress" if (4..=7).contains(&detail) => Input::Wheel,
                "RawButtonPress" => Input::Button,
                _ => return None,
            };
            return Some((input, self.ours));
        }
        None
    }
}

struct Monitor {
    child: std::process::Child,
    stopping: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn xdotool(args: &[&str]) -> Result<String, DesktopError> {
    common::text("xdotool", args)
}

fn window_ref(id: isize) -> WindowRef {
    let name = id.to_string();
    let props = common::text("xprop", &["-id", &name, "_NET_WM_PID", "WM_CLASS"]).map(|t| parse_props(&t)).unwrap_or_default();
    let exe = std::fs::read_to_string(format!("/proc/{}/comm", props.pid)).map(|s| s.trim().to_string()).unwrap_or(props.class);
    let title = xdotool(&["getwindowname", &name]).map(|t| t.trim_end().to_string()).unwrap_or_default();
    WindowRef { hwnd: id, pid: props.pid, exe, title }
}

/// 보이는 창들(앞에서 뒤) — 바탕 화면·패널 제외.
fn visible_windows() -> Vec<(isize, Rect)> {
    let ids = common::text("xprop", &["-root", "_NET_CLIENT_LIST_STACKING"]).map(|t| parse_stacking(&t)).unwrap_or_default();
    ids.into_iter()
        .filter_map(|id| {
            let name = id.to_string();
            let props = parse_props(&common::text("xprop", &["-id", &name, "_NET_WM_STATE", "_NET_WM_WINDOW_TYPE"]).ok()?);
            if props.hidden || props.shell {
                return None;
            }
            Some((id, parse_geometry(&xdotool(&["getwindowgeometry", "--shell", &name]).ok()?)?))
        })
        .collect()
}

fn contains(r: Rect, p: Point) -> bool {
    p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
}

/// 프로그램을 띄우고 끝날 때까지 기다리지 않는다.
fn spawn(program: &str, args: &[&str]) -> Result<(), DesktopError> {
    use std::process::Stdio;
    let mut child = std::process::Command::new(common::find(program)?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| DesktopError::Os(format!("could not start `{program}`: {e}")))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// 알려진 앱 → 후보 실행 파일. 없으면 빈 목록.
fn candidates(app: KnownApp) -> &'static [&'static str] {
    match app {
        KnownApp::Calendar => &["gnome-calendar", "korganizer"],
        KnownApp::Mail => &["thunderbird", "evolution", "geary"],
        KnownApp::Calculator => &["gnome-calculator", "kcalc", "galculator"],
        KnownApp::Notepad => &["gnome-text-editor", "gedit", "kate", "mousepad"],
        KnownApp::Files => &["nautilus", "dolphin", "thunar"],
        KnownApp::Browser => &["firefox", "chromium", "google-chrome"],
        KnownApp::Settings => &["gnome-control-center", "systemsettings"],
        KnownApp::Music => &["rhythmbox", "elisa"],
        KnownApp::Camera => &["snapshot", "cheese"],
        KnownApp::Slack => &["slack"],
        KnownApp::Chrome => &["google-chrome", "chromium"],
        KnownApp::Edge => &["microsoft-edge"],
        KnownApp::Word | KnownApp::Excel => &["libreoffice"],
        KnownApp::VsCode => &["code"],
        KnownApp::Teams => &["teams-for-linux"],
        KnownApp::WhatsApp | KnownApp::Folder(_) => &[],
    }
}

fn open_app(app: KnownApp) -> Result<OpenResult, DesktopError> {
    if let KnownApp::Folder(folder) = app {
        let name = match folder {
            Folder::Desktop => "Desktop",
            Folder::Downloads => "Downloads",
            Folder::Documents => "Documents",
            Folder::Pictures => "Pictures",
            Folder::Videos => "Videos",
        };
        let home = std::env::var("HOME").map_err(|_| DesktopError::Os("HOME is not set".into()))?;
        spawn("xdg-open", &[&format!("{home}/{name}")])?;
        return Ok(OpenResult { expect_exe: Vec::new() });
    }
    let program = candidates(app)
        .iter()
        .find(|p| common::find(p).is_ok())
        .ok_or_else(|| DesktopError::Os("The app is not installed.".into()))?;
    let args: &[&str] = match app {
        KnownApp::Word => &["--writer"],
        KnownApp::Excel => &["--calc"],
        _ => &[],
    };
    spawn(program, args)?;
    Ok(OpenResult { expect_exe: Vec::new() })
}

impl X11Driver {
    pub fn new(grid: Option<GridSel>) -> Self {
        X11Driver { grid, started: std::time::Instant::now() }
    }

    /// X 화면 전체 하나(여러 모니터면 합친 화면).
    fn screen(&self) -> Result<Rect, DesktopError> {
        let out = xdotool(&["getdisplaygeometry"])?;
        let mut parts = out.split_whitespace().filter_map(|v| v.parse().ok());
        match (parts.next(), parts.next()) {
            (Some(width), Some(height)) => Ok(Rect { x: 0, y: 0, width, height }),
            _ => Err(DesktopError::CaptureUnavailable("no display".into())),
        }
    }
}

impl DesktopDriver for X11Driver {
    fn display(&self) -> Result<Display, DesktopError> {
        let rect = self.screen()?;
        let list = monitors::arrange(&[RawMonitor { rect, primary: true, dpi: 96 }]);
        monitors::build_display(&list, rect, self.grid)
    }
    fn capture(&self, region: Option<Rect>) -> Result<Frame, DesktopError> {
        let frame = common::parse_xwd(&common::run("xwd", &["-root", "-silent"])?)
            .ok_or_else(|| DesktopError::CaptureUnavailable("unsupported screen format".into()))?;
        common::crop(frame, Rect { x: 0, y: 0, width: 0, height: 0 }, region)
    }
    fn cursor(&self) -> Result<Point, DesktopError> {
        let out = xdotool(&["getmouselocation", "--shell"])?;
        match (value(&out, "X"), value(&out, "Y")) {
            (Some(x), Some(y)) => Ok(Point { x, y }),
            _ => Err(DesktopError::Os("could not read the cursor".into())),
        }
    }
    fn foreground(&self) -> Option<WindowRef> {
        xdotool(&["getactivewindow"]).ok()?.trim().parse().ok().map(window_ref)
    }
    fn focused_control(&self, _: &WindowRef) -> Option<FocusRef> {
        xdotool(&["getwindowfocus"]).ok()?.trim().parse().ok().map(|hwnd| FocusRef { hwnd })
    }
    fn window_at(&self, p: Point) -> Option<WindowRef> {
        visible_windows().into_iter().find(|(_, r)| contains(*r, p)).map(|(id, _)| window_ref(id))
    }
    fn integrity(&self, window: &WindowRef) -> Integrity {
        common::integrity_of(window.pid)
    }
    fn is_own_window(&self, window: &WindowRef) -> bool {
        common::is_own(window.pid, &window.exe)
    }
    fn own_window_rects(&self) -> Vec<Rect> {
        visible_windows()
            .into_iter()
            .filter(|(id, _)| self.is_own_window(&window_ref(*id)))
            .map(|(_, rect)| rect)
            .collect()
    }
    fn input_state(&self) -> InputState {
        let query = |device: &str| common::text("xinput", &["query-state", device]).unwrap_or_default();
        let mut keys: Vec<u8> = parse_down(&query("Virtual core keyboard"), "key").into_iter().map(vk_of_keycode).collect();
        keys.sort_unstable();
        keys.dedup();
        let mouse_buttons = parse_down(&query("Virtual core pointer"), "button").iter().fold(0u8, |bits, b| {
            bits | match b {
                1 => 1,
                3 => 2,
                2 => 4,
                8 => 8,
                9 => 16,
                _ => 0,
            }
        });
        InputState { keys, mouse_buttons }
    }
    fn move_to(&self, p: Point) -> Result<(), DesktopError> {
        xdotool(&["mousemove", "--sync", &p.x.to_string(), &p.y.to_string()]).map(drop)
    }
    fn click(&self, button: Button, count: u8) -> Result<(), DesktopError> {
        let button = if button == Button::Right { "3" } else { "1" };
        xdotool(&["click", "--repeat", &count.max(1).to_string(), "--delay", "40", button]).map(drop)
    }
    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        let button = if delta > 0 { "4" } else { "5" };
        let notches = (delta.unsigned_abs() / 120).max(1).to_string();
        xdotool(&["click", "--repeat", &notches, "--delay", "10", button]).map(drop)
    }
    fn key_down(&self, key: Key) -> Result<(), DesktopError> {
        let name = common::keysym(key.vk).ok_or(DesktopError::Unsupported)?;
        xdotool(&["keydown", &name]).map(drop)
    }
    fn key_up(&self, key: Key) -> Result<(), DesktopError> {
        let name = common::keysym(key.vk).ok_or(DesktopError::Unsupported)?;
        xdotool(&["keyup", &name]).map(drop)
    }
    fn type_char(&self, unit: &TypeUnit) -> Result<(), DesktopError> {
        match unit {
            TypeUnit::Units(units) => xdotool(&["type", "--delay", "0", "--", &String::from_utf16_lossy(units)]).map(drop),
            TypeUnit::Enter => xdotool(&["key", "Return"]).map(drop),
            TypeUnit::Tab => xdotool(&["key", "Tab"]).map(drop),
        }
    }
    fn open(&self, app: KnownApp) -> Result<OpenResult, DesktopError> {
        open_app(app)
    }
    /// XInput2 원시 사건을 읽는다. 사람이 누른 것만 센다 — XTEST 장치에서 온 것은 `xdotool`(우리) 것으로 본다.
    /// 원시 사건에는 자동 반복이 없어 "Esc 길게 누르기"는 안 되고 두 번 누르기만 된다.
    fn start_input_monitor(&self, bus: Arc<InterruptBus>) -> Result<Box<dyn std::any::Any + Send>, DesktopError> {
        use std::process::Stdio;
        let fail = |why: &str| DesktopError::Os(format!("could not install the emergency stop watcher: {why}"));
        let xtest = parse_xtest_ids(&common::text("xinput", &["list"])?);
        // `stdbuf -oL` 없이는 파이프에서 출력이 모였다 나와 Esc 를 늦게 본다.
        let xinput = common::find("xinput")?;
        let mut child = std::process::Command::new(common::find("stdbuf")?)
            .arg("-oL")
            .arg(xinput)
            .args(["test-xi2", "--root"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| fail(&e.to_string()))?;
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !matches!(child.try_wait(), Ok(None)) {
            let _ = child.wait();
            return Err(fail("xinput exited"));
        }
        let out = child.stdout.take().ok_or_else(|| fail("no output"))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let reader = std::thread::spawn(move || {
            let mut parser = Xi2::default();
            for line in std::io::BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if let Some((input, ours)) = parser.line(&line, &xtest) {
                    bus.observe(input, ours);
                }
            }
            if !stop.load(Ordering::SeqCst) {
                bus.lose_hooks();
            }
        });
        Ok(Box::new(Monitor { child, stopping, reader: Some(reader) }))
    }
    fn front_app_window(&self) -> Option<WindowRef> {
        visible_windows()
            .into_iter()
            .filter(|(_, r)| r.width >= 100 && r.height >= 60)
            .map(|(id, _)| window_ref(id))
            .find(|w| !w.title.is_empty() && !self.is_own_window(w))
    }
    fn activate(&self, window: &WindowRef) -> bool {
        xdotool(&["windowactivate", "--sync", &window.hwnd.to_string()]).is_ok()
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
    fn tool_outputs_are_read() {
        let geometry = "WINDOW=1\nX=10\nY=-2\nWIDTH=300\nHEIGHT=200\nSCREEN=0\n";
        assert_eq!(parse_geometry(geometry), Some(Rect { x: 10, y: -2, width: 300, height: 200 }));
        let props = parse_props(
            "_NET_WM_PID(CARDINAL) = 4242\nWM_CLASS(STRING) = \"gedit\", \"Gedit\"\n_NET_WM_STATE(ATOM) = _NET_WM_STATE_HIDDEN\n",
        );
        assert_eq!(props, Props { pid: 4242, class: "Gedit".into(), hidden: true, shell: false });
        let stacking = "_NET_CLIENT_LIST_STACKING(WINDOW): window id # 0x1a, 0x2b\n";
        assert_eq!(parse_stacking(stacking), vec![0x2b, 0x1a]);
        assert_eq!(parse_down("key[37]=down key[38]=up button[1]=down", "key"), vec![37]);
        let list = "⎜   ↳ Virtual core XTEST pointer  id=4  [slave]\n⎜   ↳ Mouse  id=9  [slave]\n";
        assert_eq!(parse_xtest_ids(list), vec![4]);
    }

    #[test]
    fn raw_events_separate_our_input_from_the_users() {
        let mut parser = Xi2::default();
        let mut feed = |text: &str| text.lines().filter_map(|l| parser.line(l, &[5])).collect::<Vec<_>>();
        let user = "EVENT type 13 (RawKeyPress)\n    device: 3 (11)\n    detail: 9\n";
        assert_eq!(feed(user), vec![(Input::Key { vk: VK_ESCAPE, down: true }, false)]);
        let ours = "EVENT type 15 (RawButtonPress)\n    device: 2 (5)\n    detail: 1\n";
        assert_eq!(feed(ours), vec![(Input::Button, true)]);
        // 다른 사건의 detail 은 무시한다.
        assert!(feed("EVENT type 6 (Motion)\n    detail: 9\n").is_empty());
    }
}
