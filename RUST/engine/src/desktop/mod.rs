//! 데스크톱 제어 (plan/plan_skydive). 모델이 화면을 보고(P1) 입력을 보낸다(P2).
//! 규칙 출처: opensky 0.9.6 PRODUCT.md (ASK·ACT·STOP·SEE) — 대응표는 plan/plan_skydive.md §7.2.
pub mod contract;
pub mod driver;
pub mod effect;
pub mod geometry;
pub mod guard;
pub mod image_store;
pub mod interrupt;
pub mod background;
pub mod watch;

/// 열어 둔 화면 캡처 세션을 닫는다 — 실행이 끝날 때.
pub fn close_capture() {
    #[cfg(windows)]
    windows::wgc::close();
}
pub mod marks;
/// macOS·Linux 드라이버(P5, 실기 미확인). Windows 에서는 순수 부분을 시험할 때만 컴파일한다.
#[cfg(any(test, not(windows)))]
#[cfg_attr(windows, allow(dead_code))]
pub mod unix;
pub mod numbers;
pub mod monitors;
pub mod report;
pub mod review;
pub mod runner;
pub mod scale;
#[cfg(windows)]
pub mod windows;

use serde_json::{json, Value};

pub const SCREENSHOT: &str = "desktop_screenshot";
pub const ACT: &str = "desktop_act";
/// 백그라운드 모드(P4-8)에서 대상 앱을 고르는 도구.
pub const BIND: &str = "desktop_bind";
/// 화면이 바뀌는 과정을 몇 장으로 보는 읽기 도구(P4-10).
pub const WATCH: &str = "desktop_watch";

/// `desktop_act` 를 모델에 노출하는가. 통합 시험이 모두 통과한 뒤에만 `true` 로 한다(plan_skydive S2c-12).
/// 상수 한 줄로 켜고 끄며, 이 값을 확인하는 시험이 있다.
pub const ACT_EXPOSED: bool = true;

/// 통합 시험이 노출 상수를 바꾸지 않고 입력 도구를 켜는 길 — **디버그 빌드에서만** 읽는다.
/// 릴리스 산출물은 이 변수를 무시한다(`CONNECT_DESKTOP_FAKE` 와 같은 규칙).
pub const EXPOSE_ACT_ENV: &str = "CONNECT_DESKTOP_EXPOSE_ACT";

/// 이번 프로세스에서 `desktop_act` 를 모델에 노출하는가.
pub fn act_exposed() -> bool {
    ACT_EXPOSED || (cfg!(debug_assertions) && std::env::var(EXPOSE_ACT_ENV).as_deref() == Ok("1"))
}

/// 호스트가 엔진을 띄울 때 넣는 환경 변수.
/// `"1"` 이면 데스크톱 호스트가 승인 카드와 승인 직후 포커스 복원을 맡는다.
pub const HOST_ENV: &str = "CONNECT_DESKTOP_HOST";
/// 호스트 프로세스 id(쉼표 구분) — 호스트 창도 자기 창이다.
pub const HOST_PID_ENV: &str = "CONNECT_DESKTOP_HOST_PID";
/// `"vscode"` | `"vs2022"` — 있으면 IDE 브리지 모드(입력 도구를 숨긴다).
pub const BRIDGE_ENV: &str = "CONNECT_DESKTOP_BRIDGE";

/// 이 이름이 데스크톱 도구인가. 별칭은 두지 않는다(오인 호출 방지).
pub fn is_desktop_tool(name: &str) -> bool {
    matches!(crate::tools::normalize_tool_name(name).as_str(), SCREENSHOT | ACT | BIND | WATCH)
}

/// 소형 창으로 보는 컨텍스트 크기 — 스크린샷 한 장이 2,000 토큰이라 이 이하에서는 쓰지 않는다.
/// `agent.rs` 의 소형 창 경량 도구 모드 기준과 같은 값이다.
pub const SMALL_WINDOW_TOKENS: u32 = 16_384;

/// 입력을 실제로 보내는가(P4-9). 모르는 값은 더 안전한 쪽(Dry-run)이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    Drive,
    /// 계획과 검사만 하고 아무것도 보내지 않는다.
    DryRun,
    /// 연결한 앱 하나에만, 포인터와 앞 창을 건드리지 않고(P4-8).
    Background,
}

impl ExecutionMode {
    /// 적지 않았으면 `drive`. 모르는 글자와 글자가 아닌 값은 실제 입력을 하지 않는 dry-run 이다.
    fn from_setting(value: Option<&Value>) -> Self {
        match value {
            None | Some(Value::Null) => ExecutionMode::Drive,
            Some(v) => match v.as_str().map(str::trim) {
                Some("" | "drive") => ExecutionMode::Drive,
                Some("background") => ExecutionMode::Background,
                _ => ExecutionMode::DryRun,
            },
        }
    }
}

/// `desktop.executionMode` 에 정해지지 않은 값이 적혀 있으면 사용자에게 알릴 말.
pub fn execution_mode_problem(s: &crate::config::Settings) -> Option<String> {
    let desk = DesktopSettings::from_settings(s);
    let value = s.raw_get("desktop.executionMode")?;
    let wrong = desk.execution_mode == ExecutionMode::DryRun && value.as_str().map(str::trim) != Some("dry-run");
    (desk.enabled && wrong).then(|| {
        crate::i18n::tr(
            "설정 desktop.executionMode 의 값이 올바르지 않아 화면 제어를 dry-run(입력 없음)으로 실행합니다. drive, dry-run, background 중 하나로 고쳐 주세요.",
            "The setting desktop.executionMode has a value that is not valid, so desktop control runs as a dry-run (no input). Use drive, dry-run or background.",
        )
    })
}

/// `/desktop dry-run <요청>` 이면 `<요청>` — 그 지시 한 번만 Dry-run 이다.
pub fn dry_run_command(prompt: &str) -> Option<&str> {
    const HEAD: &str = "/desktop dry-run";
    let prompt = prompt.trim_start();
    // 대소문자가 다르다고 보통 지시로 넘기면 실제로 실행된다.
    let rest = prompt.get(..HEAD.len()).filter(|h| h.eq_ignore_ascii_case(HEAD)).map(|_| &prompt[HEAD.len()..])?;
    rest.starts_with(char::is_whitespace).then(|| rest.trim()).filter(|r| !r.is_empty())
}

/// 설정 묶음 — 읽는 곳은 여기 한 곳.
#[derive(Debug, Clone)]
pub struct DesktopSettings {
    pub enabled: bool,
    /// 대화에 이미지로 남겨 둘 최근 스크린샷 수 (1..=3).
    pub keep_images: usize,
    /// 스크린샷 긴 변 상한 px (768..=2048).
    pub max_image_edge: u32,
    /// JPEG 품질(0~1). 없으면 PNG (`desktop.imageFormat: "png"`).
    pub jpeg_quality: Option<f32>,
    /// 입력 승인 카드 대기 상한 ms (5,000..=120,000). 넘으면 거부로 처리한다 (ASK-2).
    pub approval_timeout_ms: u64,
    /// 입력 전에 묻는 정도 — 모르는 값은 더 많이 묻는 쪽이다.
    pub ask_before: review::AskBefore,
    /// 컨트롤 이름(버튼·메뉴 글자)을 모델 결과에 싣는가 — 기본 끔(SEE-7). 승인 카드에는 설정과 상관없이 보인다.
    pub share_control_names: bool,
    pub execution_mode: ExecutionMode,
    /// Dry-run 에서도 승인 카드를 실제로 띄워 볼 것인가.
    pub dry_run_ask_card: bool,
    /// 화면 제어 중 앱 창을 작은 띠로 접는가(P4-7, 호스트가 한다).
    pub fold_host_window: bool,
}

impl DesktopSettings {
    pub fn from_settings(s: &crate::config::Settings) -> Self {
        let edge = s.raw_u64("desktop.maxImageEdge", 1440).clamp(768, 2048) as u32;
        // `visionSpeed`: 빠름은 작게, 정밀은 크게. 모르는 값은 balanced.
        let (edge, quality) = match s.raw_str("desktop.visionSpeed").map(str::trim) {
            Some("fast") => (edge.min(1024), 0.68),
            Some("detail") => (edge.max(1920), 0.82),
            _ => (edge, 0.75),
        };
        let png = s.raw_str("desktop.imageFormat").is_some_and(|f| f.trim().eq_ignore_ascii_case("png"));
        DesktopSettings {
            enabled: s.raw_bool("desktop.enabled", false),
            keep_images: s.raw_u64("desktop.keepImages", 1).clamp(1, 3) as usize,
            max_image_edge: edge,
            jpeg_quality: (!png).then_some(quality),
            approval_timeout_ms: s.raw_u64("desktop.approvalTimeoutMs", 24_000).clamp(5_000, 120_000),
            ask_before: review::AskBefore::from_setting(s.raw_str("desktop.askBefore").unwrap_or("matters")),
            share_control_names: s.raw_bool("desktop.shareControlNames", false),
            execution_mode: ExecutionMode::from_setting(s.raw_get("desktop.executionMode")),
            dry_run_ask_card: s.raw_bool("desktop.dryRunAskCard", false),
            fold_host_window: s.raw_bool("desktop.foldHostWindow", false),
        }
    }
}

/// 왜 도구가 보이지 않는가 — `doctor`·`/status` 에 그대로 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    Disabled,
    NotWindows,
    VisionBlocked,
    SmallWindow,
}

impl Unavailable {
    /// 모델에게 돌려주는 거절 사유(영어).
    pub fn message(self) -> &'static str {
        match self {
            Unavailable::Disabled => "Desktop control is turned off in settings.",
            Unavailable::NotWindows => "Desktop control is only available on Windows (the macOS and Linux drivers are experimental and off: desktop.experimentalUnix).",
            Unavailable::VisionBlocked => "Desktop control is off because this server is remote, so the screen would not be sent.",
            Unavailable::SmallWindow => "Desktop control is off because the context window is small.",
        }
    }

    /// `/status`·`doctor` 한 줄 — UI 언어를 따른다.
    pub fn label(self) -> String {
        match self {
            Unavailable::Disabled => crate::i18n::tr("꺼짐", "off"),
            Unavailable::NotWindows => crate::i18n::tr("Windows 전용", "Windows only"),
            Unavailable::VisionBlocked => {
                crate::i18n::tr("원격 서버라 화면을 보내지 않음", "remote server — the screen is not sent")
            }
            Unavailable::SmallWindow => crate::i18n::tr("컨텍스트 창이 작음", "context window is small"),
        }
    }
}

/// 메인 에이전트의 이번 요청에서 데스크톱 도구를 노출할지 — 처음 걸리는 사유를 돌려준다.
pub fn availability(s: &crate::config::Settings, effective_window: u32) -> Result<(), Unavailable> {
    availability_on(s, effective_window, platform_supported(s))
}

/// Windows, 또는 실험 설정 `desktop.experimentalUnix` 를 켠 macOS·Linux(P5 — 실기에서 돌리지 않았다).
fn platform_supported(s: &crate::config::Settings) -> bool {
    cfg!(windows) || (cfg!(any(target_os = "macos", target_os = "linux")) && s.raw_bool("desktop.experimentalUnix", false))
}

fn availability_on(s: &crate::config::Settings, effective_window: u32, windows: bool) -> Result<(), Unavailable> {
    if !DesktopSettings::from_settings(s).enabled {
        return Err(Unavailable::Disabled);
    }
    if !windows {
        return Err(Unavailable::NotWindows);
    }
    if !crate::p12_auth::should_send_images(&s.raw["visionInput"], &s.base_url) {
        return Err(Unavailable::VisionBlocked);
    }
    if effective_window <= SMALL_WINDOW_TOKENS {
        return Err(Unavailable::SmallWindow);
    }
    Ok(())
}

/// 도구를 **실행**해도 되는가 — 노출 조건(`availability`)에서 컨텍스트 크기(휴리스틱)만 뺀 것.
/// 모델이 목록에 없는 도구 이름을 불러도(`desktop.enabled=false` 인데 `desktop_screenshot` 등) 실행하지 않게 하는 마지막 문이다.
pub fn execution_allowed(s: &crate::config::Settings) -> Result<(), Unavailable> {
    availability(s, u32::MAX)
}

/// 설정한 컨텍스트 크기(`contextWindow.maxTokens`). 없으면 기본값 — 서버에서 읽은 크기는 실행 중에만 안다.
pub fn configured_window(s: &crate::config::Settings) -> u32 {
    s.raw
        .pointer("/contextWindow/maxTokens")
        .and_then(Value::as_u64)
        .filter(|&n| n >= 2_048)
        .map_or(crate::compact::DEFAULT_WINDOW_TOKENS, |n| n.min(2_000_000) as u32)
}

/// `/status`·`doctor` 한 줄 — `데스크톱 제어: 꺼짐 | 사용 가능 | …`.
pub fn status_line(s: &crate::config::Settings, effective_window: u32) -> String {
    let background = DesktopSettings::from_settings(s).execution_mode == ExecutionMode::Background;
    let state = match availability(s, effective_window) {
        Err(why) => why.label(),
        Ok(()) => match act_availability(s, false, true).err().filter(|_| background) {
            Some(why) => format!("{} ({})", crate::i18n::tr("백그라운드 모드를 쓸 수 없음", "background mode unavailable"), why.label()),
            None => crate::i18n::tr("사용 가능", "available"),
        },
    };
    let dry = DesktopSettings::from_settings(s).execution_mode == ExecutionMode::DryRun;
    let suffix = if dry { " (Dry-run)" } else { "" };
    format!("{}: {state}{suffix}", crate::i18n::tr("데스크톱 제어", "Desktop control"))
}

/// `desktop_act` 가 이번 요청에서 막히는 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActUnavailable {
    /// 데스크톱 호스트가 아니다(CLI·하네스·다른 호스트).
    NoDesktopHost,
    /// IDE 브리지 (D-6).
    Bridge,
    /// CLI 터미널 (D-8).
    Terminal,
    ReadOnlyOrPlan,
    /// 승인 카드에 답할 사람이 없다(비대화형).
    NoHostControl,
}

impl ActUnavailable {
    /// 모델이 읽는 영어 사유.
    pub fn message(self) -> &'static str {
        match self {
            ActUnavailable::NoDesktopHost => "Desktop input is only available in the Connect Code desktop app.",
            ActUnavailable::Bridge => "Desktop input is not available in an IDE bridge.",
            ActUnavailable::Terminal => "Desktop input is not available in the terminal.",
            ActUnavailable::ReadOnlyOrPlan => "Desktop input is not allowed in plan or read-only mode.",
            ActUnavailable::NoHostControl => "Desktop input needs someone to approve it, and this run cannot ask.",
        }
    }

    /// 사용자에게 보이는 한 줄 — UI 언어를 따른다(`/numbers`·`/click`).
    pub fn label(self) -> String {
        match self {
            ActUnavailable::NoDesktopHost => crate::i18n::tr("데스크톱 앱 전용", "desktop app only"),
            ActUnavailable::Bridge => crate::i18n::tr("IDE 브리지에서는 입력할 수 없음", "no input in an IDE bridge"),
            ActUnavailable::Terminal => crate::i18n::tr("터미널에서는 입력할 수 없음", "no input in the terminal"),
            ActUnavailable::ReadOnlyOrPlan => crate::i18n::tr("계획·읽기 전용 모드", "plan or read-only mode"),
            ActUnavailable::NoHostControl => crate::i18n::tr("승인할 사람이 없는 실행", "nobody can approve in this run"),
        }
    }
}

/// `desktop_act` 를 이번 요청에 노출할지 — 화면 사용 조건(`availability`)을 통과한 뒤에 본다. 처음 걸리는 사유를 돌려준다.
pub fn act_availability(s: &crate::config::Settings, terminal: bool, host_control: bool) -> Result<(), ActUnavailable> {
    act_availability_with(
        s,
        terminal,
        host_control,
        std::env::var(HOST_ENV).as_deref() == Ok("1"),
        std::env::var_os(BRIDGE_ENV).is_some(),
    )
}

fn act_availability_with(
    s: &crate::config::Settings,
    terminal: bool,
    host_control: bool,
    desktop_host: bool,
    bridge: bool,
) -> Result<(), ActUnavailable> {
    use crate::config::{PermissionMode, RunMode};
    // Dry-run 은 아무것도 보내지 않으므로 호스트·터미널·승인 조건이 필요 없다(결정 R-4). 읽기 전용·PLAN 은 그대로 막는다.
    if DesktopSettings::from_settings(s).execution_mode == ExecutionMode::DryRun {
        return match s.permission_mode == PermissionMode::ReadOnly || s.mode == RunMode::Plan {
            true => Err(ActUnavailable::ReadOnlyOrPlan),
            false => Ok(()),
        };
    }
    if !desktop_host {
        return Err(ActUnavailable::NoDesktopHost);
    }
    if bridge {
        return Err(ActUnavailable::Bridge);
    }
    if terminal {
        return Err(ActUnavailable::Terminal);
    }
    if s.permission_mode == PermissionMode::ReadOnly || s.mode == RunMode::Plan {
        return Err(ActUnavailable::ReadOnlyOrPlan);
    }
    if !host_control {
        return Err(ActUnavailable::NoHostControl);
    }
    Ok(())
}

/// 화면 표시(`label`·`box`·`line`·번호)를 그릴 Connect Code 데스크톱 창이 있는가 — 터미널·비대화형·IDE 브리지에는 없다.
pub fn can_show_marks(terminal: bool, host_control: bool) -> bool {
    host_control && !terminal && std::env::var(HOST_ENV).as_deref() == Ok("1") && std::env::var_os(BRIDGE_ENV).is_none()
}

/// 모델에게 줄 도구 정의. `desktop_screenshot` 은 읽기라 `ReadOnly` 가시성에서도 보이고,
/// `desktop_act` 는 `ACT_EXPOSED` 이고 `act_availability` 를 통과할 때만 더해진다.
pub fn definitions(
    s: &crate::config::Settings,
    effective_window: u32,
    mode: crate::tools::VisibilityMode,
    terminal: bool,
    host_control: bool,
) -> Vec<Value> {
    definitions_with(s, effective_window, mode, act_exposed() && act_availability(s, terminal, host_control).is_ok())
}

fn definitions_with(s: &crate::config::Settings, effective_window: u32, mode: crate::tools::VisibilityMode, act: bool) -> Vec<Value> {
    if availability(s, effective_window).is_err() {
        return Vec::new();
    }
    // 백그라운드의 화면 읽기는 `desktop_bind` 로 연결한 앱만 본다 — 연결할 수 없는 실행(계획·읽기 전용·CLI·IDE)에는 내지 않는다.
    if DesktopSettings::from_settings(s).execution_mode == ExecutionMode::Background && !(act && mode != crate::tools::VisibilityMode::ReadOnly) {
        return Vec::new();
    }
    let mut defs = vec![screenshot_definition(), watch_definition()];
    if act && mode != crate::tools::VisibilityMode::ReadOnly {
        let execution = DesktopSettings::from_settings(s).execution_mode;
        let mut act = act_definition(execution == ExecutionMode::DryRun);
        if execution == ExecutionMode::Background {
            let text = act["function"]["description"].as_str().unwrap_or_default().to_string();
            act["function"]["description"] = json!(format!("Background mode is ON: bind one app with desktop_bind first, then take a screenshot of it. Only click, double_click, right_click, scroll, press (a single key, no ctrl/alt/shift), type and wait work, and the user's pointer and foreground window are not touched. {text}"));
            defs.push(bind_definition());
        }
        defs.push(act);
    }
    defs
}

fn bind_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": BIND,
            "description": "Background mode: choose the one app that desktop_screenshot and desktop_act may see and control. `list` shows the apps with windows; `bind` asks the user to approve one app; `unbind` releases it.",
            "parameters": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "enum": ["list", "bind", "unbind"] },
                    "app": { "type": "string", "description": "bind only: the program name (notepad) or part of the window title." }
                }
            }
        }
    })
}

fn act_definition(dry_run: bool) -> Value {
    let mut definition = json!({
        "type": "function",
        "function": {
            "name": ACT,
            "description": "Perform 1–8 ordered desktop actions on the display shown in the latest screenshot (the primary display if you have not taken one). Positions use 0–1000 on each axis of that screenshot. Look at the new screenshot before the next batch. The user approves anything that matters before it is sent.",
            "parameters": {
                "type": "object",
                "required": ["steps"],
                "properties": {
                    "steps": {
                        "type": "array", "minItems": 1, "maxItems": 8,
                        "items": {
                            "type": "object",
                            "required": ["action", "effect"],
                            "properties": {
                                "action": { "enum": ["open", "move", "click", "double_click", "right_click", "scroll", "press", "type", "wait", "label", "box", "line"] },
                                "x": { "type": "number", "minimum": 0, "maximum": 1000 },
                                "y": { "type": "number", "minimum": 0, "maximum": 1000 },
                                "text": { "type": "string", "description": format!("type: literal text. press: a key chord such as ctrl+s. label: the words to show. open: one of {}.", contract::APP_NAMES.join(", ")) },
                                "dy": { "type": "integer", "description": "Scroll amount. Positive is down. 100 is one wheel notch (about three lines)." },
                                "seconds": { "type": "number", "description": "wait only, 0.1–5." },
                                "size": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "box and line only: [width, height] on the same 0–1000 grid. label, box and line only draw on the user's screen to point something out; they never click." },
                                "effect": { "enum": ["none", "pay", "delete", "run", "send", "move", "agree"], "description": "What this step may cause. Say none only if it only changes the view or text." }
                            }
                        }
                    },
                    "dry_run": { "type": "boolean", "description": "true plans and checks the batch without sending any input." }
                }
            }
        }
    });
    if dry_run {
        let text = definition["function"]["description"].as_str().unwrap_or_default().to_string();
        definition["function"]["description"] =
            json!(format!("Dry-run mode is ON: the batch is planned and checked but no input is sent. {text}"));
    }
    definition
}

fn screenshot_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": SCREENSHOT,
            "description": "Capture one display and look at it. Without `display`, the display you last looked at in this run is used (the primary display at first). Returns the display size and an image. Positions in later desktop actions use 0–1000 on each axis of the displayed image. If the window you need is not visible, look at another display. A window opened by an action may appear on a different display.",
            "parameters": {
                "type": "object",
                "properties": {
                    "display": { "type": "integer", "minimum": 1, "description": "1-based display number from the `displays` list of a previous result (left-to-right, top-to-bottom)." }
                },
                "additionalProperties": false
            }
        }
    })
}

fn watch_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": WATCH,
            "description": "Watch the screen for a short time and get the frames that changed, in order (like a short clip). Use it for loading progress, animations or anything that changes over time; use desktop_screenshot for a single look. The first and last images are the whole screen; images in between may be only the changed area, described in `frames`.",
            "parameters": {
                "type": "object",
                "properties": {
                    "duration_ms": { "type": "integer", "minimum": 300, "maximum": 5000, "description": "How long to watch (default 1500)." },
                    "fps": { "type": "number", "minimum": 1, "maximum": 6, "description": "Looks per second (default 2)." },
                    "max_frames": { "type": "integer", "minimum": 2, "maximum": 6, "description": "Most images returned (default 4)." },
                    "stop_on_stable_ms": { "type": "integer", "minimum": 200, "maximum": 2000, "description": "Return early once nothing changes for this long." }
                },
                "additionalProperties": false
            }
        }
    })
}

/// 입력 실행이 멈춘 이유. `guard.rs` 와 `runner.rs` 가 함께 쓴다(부록 09 §4 의 `stopped` 코드).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    UserTookOver,
    TargetChanged,
    /// `open` 으로 연 앱이 앞에 오는 것을 보지 못했는데 다음 단계가 키 입력이다 — 그때 앞에 있는 다른 창으로 간다.
    AppNotSeen,
    /// 백그라운드: 연결한 앱은 살아 있는데 화면에 창이 없다(최소화·다른 가상 데스크톱) — 연결은 그대로 둔다.
    TargetHidden,
    DisplayChanged,
    ElevatedWindow,
    OwnWindow,
    /// 앞 단계(클릭·실행)가 화면을 바꿔 이 단계(0부터)의 대상을 다시 승인받아야 한다.
    NeedsApproval { from: usize },
    /// 토글 컨트롤을 눌렀는데 기대한 상태가 되지 않았다 — 다시 누르면 원래대로 돌아가므로 **재시도하지 않는다**(ACT-11).
    Uncertain,
    /// `Esc` 두 번(P4-4) — 실행 전체를 멈춘다.
    EmergencyStop,
    /// 입력 감시 훅이 죽었다 — 비상 정지를 볼 수 없으므로 멈춘다.
    HooksLost,
    /// 백그라운드(P4-8): 수식키 조합은 창 메시지로 보낼 수 없다.
    ModifierNeedsDrive,
    /// 백그라운드에서 할 수 없는 행동(열기·포인터 이동·표시).
    NotInBackground,
    /// 그 지점이 가려졌거나 대상 앱의 창이 아니다.
    OffTargetWindow,
    /// 비밀번호 칸이 있을 수 있다 — 글을 넣지 않는다.
    SecretField,
    /// 연결한 앱이 끝났거나 창이 다른 프로세스의 것이 됐다 — 연결을 끊는다.
    TargetGone,
    /// 백그라운드(P4-8): 앱이 앞의 동작을 아직 처리 중이라 보내지 않았다.
    Busy,
    /// `SendInput` 실패 등 — 영어 사유.
    Os(String),
}

impl Stop {
    /// 결과 JSON 의 `stopped` 코드.
    pub fn code(&self) -> &'static str {
        match self {
            Stop::Cancelled => "cancelled",
            Stop::UserTookOver => "user-took-over",
            Stop::TargetChanged => "target-changed",
            Stop::AppNotSeen => "app-not-seen",
            Stop::TargetHidden => "target-hidden",
            Stop::DisplayChanged => "display-changed",
            Stop::ElevatedWindow => "elevated-window",
            Stop::OwnWindow => "own-window",
            Stop::NeedsApproval { .. } => "needs-approval",
            Stop::Uncertain => "uncertain",
            Stop::EmergencyStop => "emergency-stop",
            Stop::HooksLost => "hooks-lost",
            Stop::ModifierNeedsDrive => "modifier-needs-drive",
            Stop::NotInBackground => "not-in-background",
            Stop::OffTargetWindow => "off-target-window",
            Stop::SecretField => "secret-field",
            Stop::TargetGone => "target-gone",
            Stop::Busy => "busy",
            Stop::Os(_) => "os-error",
        }
    }
}

impl From<driver::DesktopError> for Stop {
    fn from(error: driver::DesktopError) -> Stop {
        match error {
            driver::DesktopError::DisplayChanged => Stop::DisplayChanged,
            other => Stop::Os(other.to_string()),
        }
    }
}

/// 한 번의 `run` 동안 유지되는 데스크톱 상태 — 디스크에 저장하지 않는다.
#[derive(Debug, Default)]
pub struct RunState {
    /// 이번 실행에서 화면 전송에 동의했는가 (실행당 1회 질문).
    pub screen_consented: bool,
    /// 이번 실행에서 열린 앱 이름·창 제목의 전송에 동의했는가(`desktop_bind list`). 화면 캡처·입력의 동의를 대신하지 않는다.
    pub titles_consented: bool,
    /// 이번 실행에서 화면 제어 표시(`desktop-session`)를 이미 켰는가 — 끝날 때 한 번 끈다.
    pub session_started: bool,
    /// 이번 실행에서 마지막으로 본 모니터 — 다음 스크린샷(`display` 생략)과 `desktop_act` 가 이 모니터를 쓴다. 없으면 주 모니터.
    pub grid: Option<driver::GridSel>,
    /// 입력 감시(P4-4) — 이번 실행의 첫 `desktop_act` 에서 시작해 실행이 끝날 때까지 유지한다. 다음 실행은 새로 만든다(결정 E-5).
    pub monitor: Option<InputMonitor>,
    /// 이번 지시가 `/desktop dry-run` 으로 시작했는가.
    pub force_dry_run: bool,
    /// 이번 지시에서 마지막으로 시뮬레이션한 묶음 — 똑같은 것을 되풀이하면 멈춘다.
    pub last_dry_run: Option<String>,
    /// `/numbers` 로 띄워 둔 번호(P4-2). 지시를 넘어 남고 20초 뒤 만료한다.
    pub numbers: Option<numbers::Shown>,
    /// 사용자가 `/click N` 으로 고른 클릭을 실행하는 중 — 승인 카드를 반드시 낸다(AUTO 제외).
    pub user_click: Option<UserClick>,
    /// 백그라운드 모드에서 연결한 앱(P4-8) — 지시를 넘어 남는다. 디스크에 저장하지 않는다.
    pub bound: Option<background::Bound>,
    /// 모델에 마지막으로 보낸 화면(모니터 좌표, 원본 프레임) — 그 뒤 클릭 자리가 달라졌는지 본다(P4-10). 메모리에만.
    pub seen: Option<(driver::Rect, driver::Frame)>,
    /// 백그라운드(P4-8): 대상 앱의 메뉴·펼침 목록이 열려 있어 앞에 둔 동안, 되돌릴 사용자의 창.
    pub bg_held: Option<HeldFront>,
}

/// 메뉴가 닫히거나 실행이 끝나면 되돌릴 창.
pub struct HeldFront {
    pub user: driver::WindowRef,
    /// 대상 앱.
    pub pid: u32,
    /// 메뉴를 열기 전의 수 — 이보다 많으면 아직 열려 있다.
    pub popups: background::OpenMenus,
    pub driver: std::sync::Arc<dyn driver::DesktopDriver>,
}

impl std::fmt::Debug for HeldFront {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldFront").field("pid", &self.pid).field("popups", &self.popups).finish()
    }
}

/// 사용자가 직접 고른 클릭(P4-2).
#[derive(Debug, Clone, Default)]
pub struct UserClick {
    /// 카드를 내기 전에 다시 앞에 올릴 창(Connect Code) — 대상 창이 카드를 가릴 수 있다.
    pub card_window: Option<driver::WindowRef>,
}

impl HeldFront {
    /// 앞에 둔 앱이 아직 앞이면 사용자의 창으로 되돌린다. 창이 답할 때까지 몇 초 걸릴 수 있다 — 블로킹에서 부른다.
    pub fn give_back(self) {
        if self.driver.foreground().is_some_and(|w| w.pid == self.pid) {
            self.driver.activate(&self.user);
        }
    }
}

impl RunState {
    /// 새 지시를 시작한다 — 지시 단위 상태를 지운다.
    pub fn start_prompt(&mut self) {
        self.force_dry_run = false;
        self.last_dry_run = None;
    }

    /// 다른 대화가 됐다 — 앞 대화에서 본 화면과 고른 모니터·앱을 잊는다.
    pub fn forget_screen(&mut self) {
        self.bound = None;
        self.grid = None;
        self.seen = None;
        self.numbers = None;
    }
}

/// 실행 중인 입력 감시 — 드롭하면 훅이 풀린다.
pub struct InputMonitor {
    pub bus: std::sync::Arc<interrupt::InterruptBus>,
    pub guard: Box<dyn std::any::Any + Send>,
    /// 이 PC 의 화면을 제어하는 중이라는 표시([`claim_screen`]).
    pub claim: Option<std::fs::File>,
}

/// 이 PC 의 화면 제어를 이 실행이 맡는다. 파일을 닫으면(프로세스가 죽어도) 풀린다. 다른 창이 제어하는 중이면 `Err`.
/// 잠글 수 없는 파일 시스템이면 표시 없이 쓴다 — 잠금 때문에 기능이 막히지 않게.
pub fn claim_screen() -> Result<Option<std::fs::File>, ()> {
    claim_at(&crate::session::data_root().join("desktop-control.lock"))
}

fn claim_at(path: &std::path::Path) -> Result<Option<std::fs::File>, ()> {
    let open = || {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::File::options().create(true).truncate(false).read(true).write(true).open(path).ok()
    };
    let Some(file) = open() else { return Ok(None) };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(()),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

impl std::fmt::Debug for InputMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputMonitor").field("bus", &self.bus).finish()
    }
}

#[cfg(test)]
mod dry_run_tests {
    use super::*;

    #[test]
    fn only_one_run_controls_the_screen_at_a_time() {
        let dir = std::env::temp_dir().join(format!("connect-claim-{}", uuid::Uuid::new_v4()));
        let path = dir.join("desktop-control.lock");
        let first = claim_at(&path).unwrap();
        assert!(first.is_some());
        assert!(claim_at(&path).is_err(), "다른 창이 제어하는 중");
        drop(first);
        assert!(claim_at(&path).unwrap().is_some(), "끝나면 다시 맡을 수 있다");
        // 잠글 파일을 만들 수 없으면 막지 않는다.
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        assert!(claim_at(&dir.join("folder")).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_chat_forgets_the_screen_of_the_last_one() {
        let grid = driver::GridSel { layout: 1, rect: driver::Rect { x: 64, y: 0, width: 32, height: 32 } };
        let mut state = RunState { grid: Some(grid), ..Default::default() };
        state.forget_screen();
        assert!(state.grid.is_none() && state.seen.is_none() && state.bound.is_none() && state.numbers.is_none());
    }

    #[test]
    fn unknown_execution_mode_falls_back_to_dry_run() {
        let mode = |v: Value| ExecutionMode::from_setting(Some(&v));
        assert_eq!(ExecutionMode::from_setting(None), ExecutionMode::Drive);
        assert_eq!(mode(json!(null)), ExecutionMode::Drive);
        assert_eq!(mode(json!("")), ExecutionMode::Drive);
        assert_eq!(mode(json!("drive")), ExecutionMode::Drive);
        assert_eq!(mode(json!("background")), ExecutionMode::Background);
        for wrong in [json!("dry-run"), json!("Drvie"), json!(true), json!(1), json!(["dry-run"]), json!({ "mode": "drive" })] {
            assert_eq!(mode(wrong.clone()), ExecutionMode::DryRun, "{wrong}");
        }
    }

    #[test]
    fn only_a_wrong_execution_mode_is_reported() {
        let problem = |desktop: Value| {
            let mut s = crate::config::Settings::default();
            s.raw["desktop"] = desktop;
            execution_mode_problem(&s).is_some()
        };
        assert!(problem(json!({ "enabled": true, "executionMode": true })));
        assert!(problem(json!({ "enabled": true, "executionMode": "dryrun" })));
        assert!(!problem(json!({ "enabled": false, "executionMode": true })), "꺼져 있으면 알릴 일이 없다");
        for ok in [json!("drive"), json!("dry-run"), json!("background"), json!(null)] {
            assert!(!problem(json!({ "enabled": true, "executionMode": ok.clone() })), "{ok}");
        }
        assert!(!problem(json!({ "enabled": true })));
    }

    #[test]
    fn dry_run_command_needs_a_request() {
        assert_eq!(dry_run_command("/desktop dry-run 메모장에 입력"), Some("메모장에 입력"));
        assert_eq!(dry_run_command("/desktop dry-run"), None);
        assert_eq!(dry_run_command("/desktop dry-runs x"), None);
        assert_eq!(dry_run_command("dry-run x"), None);
        assert_eq!(dry_run_command("/Desktop Dry-Run x"), Some("x"));
        assert_eq!(dry_run_command("/desktop 화면을 정리해"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    /// `ACT_EXPOSED` 의 기대값 — 노출을 켜는 커밋에서 함께 바꾼다.
    const ACT_EXPOSED_EXPECTED: bool = true;

    fn enabled_local() -> Settings {
        let mut s = Settings::default();
        s.raw["desktop"] = json!({ "enabled": true });
        s.base_url = "http://127.0.0.1:8000/v1".into();
        s
    }

    #[test]
    fn desktop_tools_hidden_by_default() {
        let s = Settings::default();
        assert_eq!(availability_on(&s, 200_000, true), Err(Unavailable::Disabled));
        assert!(definitions(&s, 200_000, crate::tools::VisibilityMode::Full, false, true).is_empty());
    }

    #[test]
    fn desktop_tools_hidden_for_remote_auto_vision() {
        let mut s = enabled_local();
        s.base_url = "https://api.example.com/v1".into();
        s.raw["visionInput"] = json!("auto");
        assert_eq!(availability_on(&s, 200_000, true), Err(Unavailable::VisionBlocked));
    }

    #[test]
    fn desktop_tools_hidden_in_small_windows_and_off_windows() {
        let s = enabled_local();
        assert_eq!(availability_on(&s, SMALL_WINDOW_TOKENS, true), Err(Unavailable::SmallWindow));
        assert_eq!(availability_on(&s, 200_000, false), Err(Unavailable::NotWindows));
        assert_eq!(availability_on(&s, 200_000, true), Ok(()));
    }

    #[test]
    fn screenshot_definition_is_exposed_when_available_and_in_read_only_too() {
        let s = enabled_local();
        if cfg!(windows) {
            for mode in [crate::tools::VisibilityMode::Full, crate::tools::VisibilityMode::ReadOnly] {
                let defs = definitions(&s, 200_000, mode, false, true);
                // 입력 도구는 환경 변수(`CONNECT_DESKTOP_HOST`)에 따라 함께 나올 수 있다 — 다른 시험이 그것을 잠깐 켜 두므로 개수가 아니라 이름으로 본다.
                assert!(defs.iter().any(|d| d["function"]["name"] == SCREENSHOT), "{mode:?}");
            }
        }
    }

    #[test]
    fn act_exposure_constant_matches_the_released_state() {
        // `desktop_act` 노출은 이 상수 하나다. 바꿀 때는 이 시험도 함께 바꾼다(plan_skydive S2c-12).
        assert_eq!(ACT_EXPOSED, ACT_EXPOSED_EXPECTED);
    }

    fn host_ok(s: &Settings) -> Result<(), ActUnavailable> {
        act_availability_with(s, false, true, true, false)
    }

    #[test]
    fn act_needs_the_desktop_host_and_no_bridge_terminal_plan_or_missing_host_control() {
        use crate::config::{PermissionMode, RunMode};
        let s = enabled_local();
        assert_eq!(host_ok(&s), Ok(()));
        assert_eq!(act_availability_with(&s, false, true, false, false), Err(ActUnavailable::NoDesktopHost));
        assert_eq!(act_availability_with(&s, false, true, true, true), Err(ActUnavailable::Bridge));
        assert_eq!(act_availability_with(&s, true, true, true, false), Err(ActUnavailable::Terminal));
        assert_eq!(act_availability_with(&s, false, false, true, false), Err(ActUnavailable::NoHostControl));
        let mut plan = s.clone();
        plan.mode = RunMode::Plan;
        assert_eq!(host_ok(&plan), Err(ActUnavailable::ReadOnlyOrPlan));
        let mut ro = s.clone();
        ro.permission_mode = PermissionMode::ReadOnly;
        assert_eq!(host_ok(&ro), Err(ActUnavailable::ReadOnlyOrPlan));
    }

    #[test]
    fn act_definition_is_added_only_when_exposed_and_never_in_read_only_visibility() {
        let s = enabled_local();
        if !cfg!(windows) {
            return;
        }
        let names = |defs: Vec<Value>| defs.iter().map(|d| d["function"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let full = crate::tools::VisibilityMode::Full;
        assert_eq!(names(definitions_with(&s, 200_000, full, false)), vec!["desktop_screenshot", "desktop_watch"]);
        assert_eq!(names(definitions_with(&s, 200_000, full, true)), vec!["desktop_screenshot", "desktop_watch", "desktop_act"]);
        assert_eq!(names(definitions_with(&s, 200_000, crate::tools::VisibilityMode::ReadOnly, true)), vec!["desktop_screenshot", "desktop_watch"]);
        // 정의 모양: effect 는 필수이고 행동 12종이 모두 있다.
        let def = act_definition(false);
        assert_eq!(def["function"]["parameters"]["properties"]["steps"]["items"]["required"], json!(["action", "effect"]));
        assert_eq!(def["function"]["parameters"]["properties"]["steps"]["items"]["properties"]["action"]["enum"].as_array().unwrap().len(), 12);
    }

    #[test]
    fn approval_settings_are_clamped_and_unknown_ask_values_ask_more() {
        let mut s = Settings::default();
        s.raw["desktop"] = json!({ "approvalTimeoutMs": 10, "askBefore": "never" });
        let d = DesktopSettings::from_settings(&s);
        assert_eq!(d.approval_timeout_ms, 5_000);
        assert_eq!(d.ask_before, review::AskBefore::Every);
        s.raw["desktop"] = json!({ "approvalTimeoutMs": 9_999_999 });
        let d = DesktopSettings::from_settings(&s);
        assert_eq!((d.approval_timeout_ms, d.ask_before), (120_000, review::AskBefore::Matters));
        assert_eq!(DesktopSettings::from_settings(&Settings::default()).approval_timeout_ms, 24_000);
    }

    /// 노출 상수(`ACT_EXPOSED`)와 실제 목록이 짝이다 — 데스크톱 호스트 안에서 조건이 모두 맞으면 `desktop_act` 가 **있어야** 하고,
    /// 호스트가 아니면(`HOST_ENV` 없음) 숨겨져야 한다. (예전 시험은 후자만 검사하고 이름은 노출 전 단계를 말해 상수와 어긋났다.)
    #[test]
    fn act_exposure_matches_the_constant_and_the_host() {
        if !cfg!(windows) {
            return;
        }
        let s = enabled_local();
        let full = crate::tools::VisibilityMode::Full;
        let in_host = act_availability_with(&s, false, true, true, false).is_ok();
        assert!(in_host, "in the desktop host with approval control, desktop_act must be available");
        let names = |act: bool| {
            definitions_with(&s, 200_000, full, act).iter().map(|d| d["function"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(ACT_EXPOSED && in_host).contains(&ACT.to_string()), ACT_EXPOSED);
        // 호스트 밖(CLI)에서는 상수와 상관없이 숨는다.
        assert_eq!(act_availability_with(&s, false, true, false, false), Err(ActUnavailable::NoDesktopHost));
        assert_eq!(act_availability_with(&s, true, true, true, false), Err(ActUnavailable::Terminal));
        assert_eq!(act_availability_with(&s, false, true, true, true), Err(ActUnavailable::Bridge));
    }

    /// plan/46 K-24: 연결할 수 없는 실행의 백그라운드 모드에는 화면 도구를 내지 않는다.
    #[test]
    fn background_mode_offers_nothing_when_an_app_cannot_be_bound() {
        if !cfg!(windows) {
            return;
        }
        let mut s = enabled_local();
        s.raw["desktop"]["executionMode"] = json!("background");
        let names = |mode, act| definitions_with(&s, 200_000, mode, act).iter().map(|d| d["function"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(names(crate::tools::VisibilityMode::ReadOnly, true).is_empty());
        assert!(names(crate::tools::VisibilityMode::Full, false).is_empty());
        assert!(names(crate::tools::VisibilityMode::Full, true).contains(&BIND.to_string()));
    }

    #[test]
    fn execution_is_refused_when_the_feature_is_off_but_not_for_a_small_window() {
        let off = Settings::default();
        assert_eq!(execution_allowed(&off), Err(Unavailable::Disabled));
        if cfg!(windows) {
            assert_eq!(execution_allowed(&enabled_local()), Ok(()), "작은 창은 노출 휴리스틱일 뿐 실행 거부 사유가 아니다");
            let mut remote = enabled_local();
            remote.base_url = "https://api.example.com/v1".into();
            assert_eq!(execution_allowed(&remote), Err(Unavailable::VisionBlocked));
        }
        assert!(Unavailable::Disabled.message().contains("turned off"));
    }

    #[test]
    fn desktop_tool_names_are_recognised_without_aliases() {
        assert!(is_desktop_tool("desktop_screenshot"));
        assert!(is_desktop_tool("desktop_act"));
        assert!(!is_desktop_tool("screenshot"));
        assert!(!is_desktop_tool("bash"));
    }

    #[test]
    fn settings_are_clamped() {
        let mut s = Settings::default();
        s.raw["desktop"] = json!({ "enabled": true, "keepImages": 9, "maxImageEdge": 100 });
        let d = DesktopSettings::from_settings(&s);
        assert_eq!((d.keep_images, d.max_image_edge), (3, 768));
        assert!(!DesktopSettings::from_settings(&Settings::default()).enabled);
    }
}
