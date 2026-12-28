//! 모델이 보낸 `desktop_act` 입력의 계약 — opensky app/commands.js `validate` (MIT) 를 옮겼다.
//! 검증은 묶음 전체를 먼저 본다. 하나라도 어기면 아무 입력도 보내지 않는다.
//!
//! 이 모듈은 순수 함수만 둔다(Win32 호출 없음) — 어느 OS 에서나 시험이 돈다.
use super::driver::{Key, TypeUnit};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

pub const MAX_STEPS: usize = 8;
pub const MAX_TEXT_CHARS: usize = 5_000;
pub const MAX_SCROLL: i32 = 3_000;
pub const MIN_WAIT_SECONDS: f64 = 0.1;
pub const MAX_WAIT_SECONDS: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    Move,
    Click,
    DoubleClick,
    RightClick,
    Scroll,
    Press,
    Type,
    Wait,
    /// 화면 표시(P4-1) — 입력을 보내지 않는다.
    Label,
    Box,
    Line,
}

/// `label` 글의 상한.
pub const MAX_LABEL_CHARS: usize = 120;

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Open => "open",
            Action::Move => "move",
            Action::Click => "click",
            Action::DoubleClick => "double_click",
            Action::RightClick => "right_click",
            Action::Scroll => "scroll",
            Action::Press => "press",
            Action::Type => "type",
            Action::Wait => "wait",
            Action::Label => "label",
            Action::Box => "box",
            Action::Line => "line",
        }
    }

    fn parse(name: &str) -> Option<Action> {
        Some(match name {
            "open" => Action::Open,
            "move" => Action::Move,
            "click" => Action::Click,
            "double_click" => Action::DoubleClick,
            "right_click" => Action::RightClick,
            "scroll" => Action::Scroll,
            "press" => Action::Press,
            "type" => Action::Type,
            "wait" => Action::Wait,
            "label" => Action::Label,
            "box" => Action::Box,
            "line" => Action::Line,
            _ => return None,
        })
    }

    /// 위치(`x`,`y`)가 필수인가.
    fn needs_position(self) -> bool {
        matches!(self, Action::Move | Action::Click | Action::DoubleClick | Action::RightClick | Action::Label | Action::Box | Action::Line)
    }

    /// 위치가 있으면 안 되는가 — 있으면 모델의 의도가 어긋난 신호라 거부한다.
    fn forbids_position(self) -> bool {
        matches!(self, Action::Open | Action::Type | Action::Press | Action::Wait)
    }
}

/// 모델이 선언하는 결과. 판정 순서는 `effect.rs` 의 ORDER.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declared {
    None,
    Pay,
    Delete,
    Run,
    Send,
    Move,
    Agree,
}

impl Declared {
    fn parse(name: &str) -> Option<Declared> {
        Some(match name {
            "none" => Declared::None,
            "pay" => Declared::Pay,
            "delete" => Declared::Delete,
            "run" => Declared::Run,
            "send" => Declared::Send,
            "move" => Declared::Move,
            "agree" => Declared::Agree,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub action: Action,
    /// 0..=1000 격자. click·double_click·right_click·move 는 필수, scroll 은 선택.
    pub at: Option<(f64, f64)>,
    /// type: 입력할 글 그대로 / press: 정규화된 조합키 / open: 정규화된 앱 이름
    pub text: Option<String>,
    pub dy: Option<i32>,
    pub seconds: Option<f64>,
    /// box·line: 격자 단위 [너비, 높이]. line 은 음수면 왼쪽·위로 간다.
    pub size: Option<(f64, f64)>,
    pub declared: Declared,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ContractError {
    #[error("Expected 1–8 actions")]
    Count,
    // 모델이 보낸 글은 문구에 싣지 않는다 — 오류는 실행 기록에 남고, 그 글이 입력하려던 글일 수 있다.
    #[error("Unsupported action. Use open, move, click, double_click, right_click, scroll, press, type, wait, label, box or line")]
    Unsupported(String),
    #[error("{0} is not available in this version")]
    Later(String),
    #[error("Invalid text in step {0}")]
    Text(usize),
    #[error("Unsupported app. open takes one of: {}", APP_NAMES.join(", "))]
    App(String),
    #[error("Unsupported shortcut. press takes one key or chord such as enter, ctrl+s or alt+tab; use type for text")]
    Shortcut(String),
    #[error("Invalid scroll amount in step {0}")]
    Scroll(usize),
    #[error("Invalid wait in step {0}")]
    Wait(usize),
    #[error("Invalid position in step {0}")]
    Position(usize),
    #[error("Missing or invalid effect in step {0}")]
    Effect(usize),
}

/// 이 버전에는 없는 opensky 액션 — 모르는 이름과 구분해 알려 준다.
const LATER_ACTIONS: &[&str] = &["copy_region", "record"];

pub fn is_known_action(name: &str) -> bool {
    Action::parse(name).is_some() || LATER_ACTIONS.contains(&name)
}

pub fn is_known_effect(name: &str) -> bool {
    Declared::parse(name).is_some()
}

/// 모델 입력 → 검증된 묶음. 첫 실패에서 멈추고 그 오류만 돌려준다. 단계 번호는 1부터.
pub fn parse(input: &Value) -> Result<Batch, ContractError> {
    let raw = input.get("steps").and_then(Value::as_array).ok_or(ContractError::Count)?;
    if raw.is_empty() || raw.len() > MAX_STEPS {
        return Err(ContractError::Count);
    }
    let mut steps = Vec::with_capacity(raw.len());
    for (index, value) in raw.iter().enumerate() {
        steps.push(parse_step(index + 1, value)?);
    }
    Ok(Batch { steps })
}

fn parse_step(n: usize, value: &Value) -> Result<Step, ContractError> {
    let name = value.get("action").and_then(Value::as_str).unwrap_or("");
    let action = match Action::parse(name) {
        Some(action) => action,
        None if LATER_ACTIONS.contains(&name) => return Err(ContractError::Later(name.to_string())),
        None => return Err(ContractError::Unsupported(name.to_string())),
    };
    let declared = value
        .get("effect")
        .and_then(Value::as_str)
        .and_then(Declared::parse)
        .ok_or(ContractError::Effect(n))?;

    let mut step = Step { action, at: None, text: None, dy: None, seconds: None, size: None, declared };
    // 표시는 아무것도 바꾸지 않는다 — 다른 effect 를 붙이면 의도가 어긋난 신호라 거부한다.
    if matches!(action, Action::Label | Action::Box | Action::Line) && declared != Declared::None {
        return Err(ContractError::Effect(n));
    }
    if action == Action::Label {
        let text = value.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() || text.chars().count() > MAX_LABEL_CHARS || text.chars().any(char::is_control) {
            return Err(ContractError::Text(n));
        }
        step.text = Some(text.to_string());
    }
    if matches!(action, Action::Box | Action::Line) {
        let size = value.get("size").and_then(Value::as_array).filter(|s| s.len() == 2);
        let part = |i: usize| size.and_then(|s| s[i].as_f64()).filter(|v| v.is_finite() && v.abs() <= 1000.0);
        let (w, h) = (part(0).ok_or(ContractError::Position(n))?, part(1).ok_or(ContractError::Position(n))?);
        let ok = if action == Action::Box { w > 0.0 && h > 0.0 } else { w != 0.0 || h != 0.0 };
        if !ok {
            return Err(ContractError::Position(n));
        }
        step.size = Some((w, h));
    }

    if matches!(action, Action::Open | Action::Type | Action::Press) {
        let text = value.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
            return Err(ContractError::Text(n));
        }
        // 보이지 않는 제어문자는 카드에 숨은 글자가 들어가게 하므로 막는다(ASK-4). 줄바꿈·탭은 허용.
        if action == Action::Type && text.chars().any(is_hidden_control) {
            return Err(ContractError::Text(n));
        }
        step.text = Some(match action {
            Action::Open => normalize_app(text).ok_or_else(|| ContractError::App(text.to_string()))?.0,
            Action::Press => {
                let chord = normalize_shortcut(text);
                if !is_chord(&chord) {
                    return Err(ContractError::Shortcut(text.to_string()));
                }
                chord
            }
            _ => text.to_string(),
        });
    }

    if action == Action::Scroll {
        // 정수만 — `1.5`·`2.0` 은 거부한다. 0 은 의미가 없다.
        let dy = value.get("dy").and_then(Value::as_i64).ok_or(ContractError::Scroll(n))?;
        if dy == 0 || dy.unsigned_abs() > MAX_SCROLL as u64 {
            return Err(ContractError::Scroll(n));
        }
        step.dy = Some(dy as i32);
    }

    if action == Action::Wait {
        let seconds = value.get("seconds").and_then(Value::as_f64).ok_or(ContractError::Wait(n))?;
        if !seconds.is_finite() || !(MIN_WAIT_SECONDS..=MAX_WAIT_SECONDS).contains(&seconds) {
            return Err(ContractError::Wait(n));
        }
        step.seconds = Some(seconds);
    }

    step.at = parse_position(n, value, action)?;
    Ok(step)
}

/// `x`·`y` 는 둘 다 있거나 둘 다 없다. `null` 은 없는 것으로 본다.
fn parse_position(n: usize, value: &Value, action: Action) -> Result<Option<(f64, f64)>, ContractError> {
    let field = |key: &str| value.get(key).filter(|v| !v.is_null());
    let (x, y) = (field("x"), field("y"));
    let at = match (x, y) {
        (None, None) => None,
        (Some(x), Some(y)) => {
            let (x, y) = (x.as_f64(), y.as_f64());
            match (x, y) {
                (Some(x), Some(y)) if x.is_finite() && y.is_finite() && (0.0..=1000.0).contains(&x) && (0.0..=1000.0).contains(&y) => {
                    Some((x, y))
                }
                _ => return Err(ContractError::Position(n)),
            }
        }
        _ => return Err(ContractError::Position(n)),
    };
    if at.is_none() && action.needs_position() {
        return Err(ContractError::Position(n));
    }
    if at.is_some() && action.forbids_position() {
        return Err(ContractError::Position(n));
    }
    Ok(at)
}

/// U+0000–U+001F 중 `\n`·`\r`·`\t` 를 뺀 것과 U+007F.
fn is_hidden_control(c: char) -> bool {
    (c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t')) || c == '\u{7f}'
}

// ───────────────────────── 앱 이름 ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Folder {
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Videos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum KnownApp {
    Calendar,
    Mail,
    Calculator,
    Notepad,
    Files,
    Browser,
    Settings,
    Music,
    Camera,
    Slack,
    Folder(Folder),
    Chrome,
    Edge,
    Word,
    Excel,
    VsCode,
    WhatsApp,
    Teams,
}

/// `open` 이 받는 이름 — 모델에게 알려 주는 목록. [`known_app`] 의 이름과 같아야 한다(시험이 확인한다).
pub const APP_NAMES: &[&str] = &[
    "calendar", "mail", "calculator", "notepad", "files", "browser", "settings", "music", "camera", "slack", "desktop", "downloads", "documents",
    "pictures", "videos", "chrome", "edge", "word", "excel", "vscode", "whatsapp", "teams",
];

/// opensky `commands.js` 의 별칭 표.
const APP_ALIASES: &[(&str, &str)] = &[
    ("safari", "browser"),
    ("web browser", "browser"),
    ("default browser", "browser"),
    ("google chrome", "chrome"),
    ("microsoft edge", "edge"),
    ("microsoft word", "word"),
    ("microsoft excel", "excel"),
    ("microsoft teams", "teams"),
    ("visual studio code", "vscode"),
    ("vs code", "vscode"),
    ("finder", "files"),
    ("file explorer", "files"),
    ("system settings", "settings"),
    ("system preferences", "settings"),
    ("photo booth", "camera"),
    ("apple music", "music"),
];

fn known_app(name: &str) -> Option<KnownApp> {
    Some(match name {
        "calendar" => KnownApp::Calendar,
        "mail" => KnownApp::Mail,
        "calculator" => KnownApp::Calculator,
        "notes" | "notepad" | "textedit" => KnownApp::Notepad,
        "files" => KnownApp::Files,
        "browser" => KnownApp::Browser,
        "settings" => KnownApp::Settings,
        "music" | "spotify" => KnownApp::Music,
        "camera" => KnownApp::Camera,
        "slack" => KnownApp::Slack,
        "desktop" => KnownApp::Folder(Folder::Desktop),
        "downloads" => KnownApp::Folder(Folder::Downloads),
        "documents" => KnownApp::Folder(Folder::Documents),
        "pictures" => KnownApp::Folder(Folder::Pictures),
        "videos" => KnownApp::Folder(Folder::Videos),
        "chrome" => KnownApp::Chrome,
        "edge" => KnownApp::Edge,
        "word" => KnownApp::Word,
        "excel" => KnownApp::Excel,
        "vscode" => KnownApp::VsCode,
        "whatsapp" => KnownApp::WhatsApp,
        "teams" => KnownApp::Teams,
        _ => return None,
    })
}

/// 앞뒤 공백 제거 → 소문자 → 연속 공백 하나로 → 끝의 `.app` 제거 → 별칭 표. 허용 목록에 없으면 `None`.
/// Connect Code 자신(`connect`)은 목록에 없다 — 자기 창은 열지 않는다.
pub fn normalize_app(text: &str) -> Option<(String, KnownApp)> {
    let lowered = text.trim().to_lowercase();
    let collapsed = lowered.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = collapsed.strip_suffix(".app").map(str::trim_end).unwrap_or(&collapsed).to_string();
    let name = APP_ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map(|(_, target)| target.to_string())
        .unwrap_or(name);
    known_app(&name).map(|app| (name, app))
}

// ───────────────────────── 조합키 ─────────────────────────

const KEY_ALIASES: &[(&str, &str)] = &[
    ("control", "ctrl"),
    ("ctl", "ctrl"),
    ("cmd", "primary"),
    ("command", "primary"),
    ("win", "meta"),
    ("windows", "meta"),
    ("super", "meta"),
    ("os", "meta"),
    ("gui", "meta"),
    ("option", "alt"),
    ("opt", "alt"),
    ("return", "enter"),
    ("cr", "enter"),
    ("esc", "escape"),
    ("del", "delete"),
    ("bs", "backspace"),
    ("spacebar", "space"),
    ("space bar", "space"),
    ("arrowup", "up"),
    ("arrow_up", "up"),
    ("arrow up", "up"),
    ("arrowdown", "down"),
    ("arrow_down", "down"),
    ("arrow down", "down"),
    ("arrowleft", "left"),
    ("arrow_left", "left"),
    ("arrow left", "left"),
    ("arrowright", "right"),
    ("arrow_right", "right"),
    ("arrow right", "right"),
    ("pgup", "pageup"),
    ("page_up", "pageup"),
    ("page up", "pageup"),
    ("prior", "pageup"),
    ("pgdn", "pagedown"),
    ("page_down", "pagedown"),
    ("page down", "pagedown"),
    ("next", "pagedown"),
    ("equal", "="),
    ("equals", "="),
    ("minus", "-"),
    ("dash", "-"),
    ("hyphen", "-"),
    ("comma", ","),
    ("period", "."),
    ("dot", "."),
    ("slash", "/"),
    ("forwardslash", "/"),
    ("bracketleft", "["),
    ("leftbracket", "["),
    ("bracketright", "]"),
    ("rightbracket", "]"),
];

static CHORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:(?:primary|ctrl|alt|shift|meta)\+){0,4}(?:[a-z0-9,./=\[\]-]|space|enter|tab|escape|backspace|delete|home|end|left|right|up|down|pageup|pagedown)$",
    )
    .expect("고정 정규식")
});

/// 소문자 → 공백 정리 → `+` 주변 공백 제거 → 조각마다 별칭. **빈 조각은 남긴다**(`"+delete"`, `"ctrl++a"` 가 거부되게).
pub fn normalize_shortcut(text: &str) -> String {
    let lowered = text.trim().to_lowercase();
    let collapsed = lowered.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .split('+')
        .map(|piece| {
            let piece = piece.trim();
            KEY_ALIASES.iter().find(|(alias, _)| *alias == piece).map(|(_, target)| *target).unwrap_or(piece)
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// 허용하는 조합키 모양인가.
pub fn is_chord(chord: &str) -> bool {
    CHORD.is_match(chord)
}

/// 정규화된 조합(`primary+shift+s`)을 누를 순서의 키 목록으로. 마지막 조각이 주 키, 앞 조각은 수식키.
/// `primary` 는 Windows·Linux 에서 Ctrl, macOS 에서 Command 다. 모르는 조각이 있으면 `None`.
pub fn chord_keys(chord: &str) -> Option<Vec<Key>> {
    chord.split('+').map(vk_of).collect()
}

fn vk_of(name: &str) -> Option<Key> {
    let plain = |vk: u16| Some(Key { vk, extended: false });
    let ext = |vk: u16| Some(Key { vk, extended: true });
    match name {
        "primary" if cfg!(target_os = "macos") => ext(0x5B),
        "ctrl" | "primary" => plain(0x11),
        "shift" => plain(0x10),
        "alt" => plain(0x12),
        "meta" => ext(0x5B),
        "enter" => plain(0x0D),
        "tab" => plain(0x09),
        "space" => plain(0x20),
        "escape" => plain(0x1B),
        "backspace" => plain(0x08),
        "delete" => ext(0x2E),
        "home" => ext(0x24),
        "end" => ext(0x23),
        "pageup" => ext(0x21),
        "pagedown" => ext(0x22),
        "left" => ext(0x25),
        "up" => ext(0x26),
        "right" => ext(0x27),
        "down" => ext(0x28),
        "-" => plain(0xBD),
        "=" => plain(0xBB),
        "," => plain(0xBC),
        "." => plain(0xBE),
        "/" => plain(0xBF),
        "[" => plain(0xDB),
        "]" => plain(0xDD),
        single if single.len() == 1 => {
            let c = single.as_bytes()[0];
            match c {
                b'a'..=b'z' => plain(c.to_ascii_uppercase() as u16),
                b'0'..=b'9' => plain(c as u16),
                _ => None,
            }
        }
        _ => None,
    }
}

/// 글을 입력 단위로: `\n` → Enter, `\r` → 건너뜀(`\r\n` 이 Enter 두 번이 되지 않게), `\t` → Tab,
/// 그 밖 → 글자 하나의 UTF-16 유닛들(보조 평면 글자는 유닛 2개가 한 번에 간다).
pub fn type_units(text: &str) -> Vec<TypeUnit> {
    text.chars()
        .filter_map(|c| match c {
            '\r' => None,
            '\n' => Some(TypeUnit::Enter),
            '\t' => Some(TypeUnit::Tab),
            other => {
                let mut buf = [0u16; 2];
                Some(TypeUnit::Units(other.encode_utf16(&mut buf).to_vec()))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(step: Value) -> Result<Batch, ContractError> {
        parse(&json!({ "steps": [step] }))
    }

    fn click_at(x: f64, y: f64) -> Value {
        json!({ "action": "click", "x": x, "y": y, "effect": "none" })
    }

    #[test]
    fn valid_batch_round_trips() {
        let batch = parse(&json!({ "steps": [
            { "action": "open", "text": "  Google Chrome ", "effect": "none" },
            { "action": "click", "x": 500, "y": 250.5, "effect": "none" },
            { "action": "type", "text": "hello", "effect": "none" },
            { "action": "press", "text": "Control + A", "effect": "none" },
            { "action": "scroll", "dy": -120, "effect": "none" },
            { "action": "wait", "seconds": 0.5, "effect": "none" }
        ]}))
        .unwrap();
        assert_eq!(batch.steps.len(), 6);
        assert_eq!(batch.steps[0].text.as_deref(), Some("chrome"));
        assert_eq!(batch.steps[1].at, Some((500.0, 250.5)));
        assert_eq!(batch.steps[3].text.as_deref(), Some("ctrl+a"));
        assert_eq!(batch.steps[4].dy, Some(-120));
    }

    #[test]
    fn empty_or_oversized_batches_are_rejected() {
        assert_eq!(parse(&json!({ "steps": [] })), Err(ContractError::Count));
        assert_eq!(parse(&json!({})), Err(ContractError::Count));
        let nine: Vec<Value> = (0..9).map(|_| click_at(1.0, 1.0)).collect();
        assert_eq!(parse(&json!({ "steps": nine })), Err(ContractError::Count));
        let eight: Vec<Value> = (0..8).map(|_| click_at(1.0, 1.0)).collect();
        assert!(parse(&json!({ "steps": eight })).is_ok());
    }

    #[test]
    fn one_bad_step_rejects_the_whole_batch() {
        let result = parse(&json!({ "steps": [click_at(1.0, 1.0), { "action": "teleport", "effect": "none" }] }));
        assert_eq!(result, Err(ContractError::Unsupported("teleport".into())));
    }

    #[test]
    fn opensky_only_actions_say_not_available_yet() {
        for name in ["copy_region", "record"] {
            assert_eq!(one(json!({ "action": name, "effect": "none" })), Err(ContractError::Later(name.into())));
        }
    }

    #[test]
    fn effect_is_required_and_must_be_known() {
        assert_eq!(one(json!({ "action": "click", "x": 1, "y": 1 })), Err(ContractError::Effect(1)));
        assert_eq!(one(json!({ "action": "click", "x": 1, "y": 1, "effect": "explode" })), Err(ContractError::Effect(1)));
        assert_eq!(one(json!({ "action": "click", "x": 1, "y": 1, "effect": "record" })), Err(ContractError::Effect(1)));
    }

    #[test]
    fn text_must_be_non_empty_and_at_most_5000_chars() {
        assert_eq!(one(json!({ "action": "type", "text": "", "effect": "none" })), Err(ContractError::Text(1)));
        assert_eq!(one(json!({ "action": "type", "effect": "none" })), Err(ContractError::Text(1)));
        let ok = "가".repeat(5_000);
        assert!(one(json!({ "action": "type", "text": ok, "effect": "none" })).is_ok());
        let long = "가".repeat(5_001);
        assert_eq!(one(json!({ "action": "type", "text": long, "effect": "none" })), Err(ContractError::Text(1)));
    }

    #[test]
    fn every_listed_app_name_can_be_opened() {
        let apps: Vec<KnownApp> = APP_NAMES.iter().map(|name| normalize_app(name).unwrap_or_else(|| panic!("{name}")).1).collect();
        for (_, target) in APP_ALIASES {
            let app = known_app(target).unwrap();
            assert!(apps.contains(&app), "{target}");
        }
        assert!(ContractError::App("x".into()).to_string().contains("calculator"));
    }

    #[test]
    fn unknown_apps_and_shortcuts_are_rejected() {
        assert_eq!(
            one(json!({ "action": "open", "text": "cmd.exe", "effect": "none" })),
            Err(ContractError::App("cmd.exe".into()))
        );
        assert_eq!(
            one(json!({ "action": "open", "text": "Connect Code", "effect": "none" })),
            Err(ContractError::App("Connect Code".into()))
        );
        for bad in ["+delete", "ctrl++a", "ctrl+", "ctrl+shift+alt+meta+primary+a", "f13", "ctrl+ab"] {
            assert!(
                matches!(one(json!({ "action": "press", "text": bad, "effect": "none" })), Err(ContractError::Shortcut(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn scroll_needs_a_nonzero_integer_within_3000() {
        let scroll = |dy: Value| one(json!({ "action": "scroll", "dy": dy, "effect": "none" }));
        assert!(scroll(json!(1)).is_ok());
        assert!(scroll(json!(-3000)).is_ok());
        assert!(scroll(json!(3000)).is_ok());
        for bad in [json!(0), json!(3001), json!(-3001), json!(1.5), json!(2.0), json!("5"), json!(null)] {
            assert_eq!(scroll(bad.clone()), Err(ContractError::Scroll(1)), "{bad}");
        }
        assert_eq!(one(json!({ "action": "scroll", "effect": "none" })), Err(ContractError::Scroll(1)));
    }

    #[test]
    fn wait_is_between_a_tenth_and_five_seconds() {
        let wait = |s: Value| one(json!({ "action": "wait", "seconds": s, "effect": "none" }));
        assert!(wait(json!(0.1)).is_ok());
        assert!(wait(json!(5)).is_ok());
        for bad in [json!(0.09), json!(5.01), json!(-1), json!("2"), json!(null)] {
            assert_eq!(wait(bad.clone()), Err(ContractError::Wait(1)), "{bad}");
        }
    }

    #[test]
    fn positions_are_checked_in_range_and_in_pairs() {
        assert!(one(click_at(0.0, 1000.0)).is_ok());
        assert_eq!(one(click_at(-0.1, 5.0)), Err(ContractError::Position(1)));
        assert_eq!(one(click_at(5.0, 1000.1)), Err(ContractError::Position(1)));
        assert_eq!(one(json!({ "action": "click", "x": 5, "effect": "none" })), Err(ContractError::Position(1)));
        assert_eq!(one(json!({ "action": "click", "x": "5", "y": 5, "effect": "none" })), Err(ContractError::Position(1)));
        // 위치 필수 액션
        for action in ["move", "click", "double_click", "right_click"] {
            assert_eq!(one(json!({ "action": action, "effect": "none" })), Err(ContractError::Position(1)), "{action}");
        }
        // scroll 은 선택
        assert!(one(json!({ "action": "scroll", "dy": 5, "x": 10, "y": 10, "effect": "none" })).is_ok());
    }

    #[test]
    fn position_on_a_positionless_action_is_rejected_not_ignored() {
        for step in [
            json!({ "action": "type", "text": "a", "x": 1, "y": 1, "effect": "none" }),
            json!({ "action": "press", "text": "tab", "x": 1, "y": 1, "effect": "none" }),
            json!({ "action": "open", "text": "files", "x": 1, "y": 1, "effect": "none" }),
            json!({ "action": "wait", "seconds": 1, "x": 1, "y": 1, "effect": "none" }),
        ] {
            assert_eq!(one(step.clone()), Err(ContractError::Position(1)), "{step}");
        }
    }

    #[test]
    fn unknown_fields_are_ignored() {
        assert!(one(json!({ "action": "click", "x": 1, "y": 1, "w": 4, "h": 4, "effect": "none" })).is_ok());
    }

    #[test]
    fn step_numbers_start_at_one_and_point_at_the_bad_step() {
        let result = parse(&json!({ "steps": [click_at(1.0, 1.0), click_at(1.0, 1.0), { "action": "wait", "seconds": 99, "effect": "none" }] }));
        assert_eq!(result, Err(ContractError::Wait(3)));
    }

    #[test]
    fn app_names_normalize_aliases_and_dot_app() {
        assert_eq!(normalize_app("Safari").unwrap().1, KnownApp::Browser);
        assert_eq!(normalize_app("  VS   Code ").unwrap().0, "vscode");
        assert_eq!(normalize_app("Calculator.app").unwrap().1, KnownApp::Calculator);
        assert_eq!(normalize_app("Notes").unwrap().1, KnownApp::Notepad);
        assert_eq!(normalize_app("Downloads").unwrap().1, KnownApp::Folder(Folder::Downloads));
        assert_eq!(normalize_app("File Explorer").unwrap().1, KnownApp::Files);
        assert!(normalize_app("powershell").is_none());
        assert!(normalize_app("").is_none());
    }

    #[test]
    fn hidden_control_characters_are_rejected_in_typed_text() {
        for bad in ["a\u{0}b", "a\u{7}b", "a\u{1b}[31m", "a\u{7f}"] {
            assert_eq!(one(json!({ "action": "type", "text": bad, "effect": "none" })), Err(ContractError::Text(1)), "{bad:?}");
        }
        assert!(one(json!({ "action": "type", "text": "line1\r\nline2\tcol", "effect": "none" })).is_ok());
    }

    #[test]
    fn chord_keys_put_modifiers_first_and_map_primary_to_ctrl() {
        let keys = chord_keys("primary+shift+s").unwrap();
        assert_eq!(keys.iter().map(|k| k.vk).collect::<Vec<_>>(), vec![0x11, 0x10, 0x53]);
        assert_eq!(chord_keys("delete").unwrap(), vec![Key { vk: 0x2E, extended: true }]);
        assert_eq!(chord_keys("meta+e").unwrap()[0], Key { vk: 0x5B, extended: true });
        assert_eq!(chord_keys("ctrl+-").unwrap()[1].vk, 0xBD);
        assert_eq!(chord_keys("9").unwrap()[0].vk, 0x39);
        assert!(chord_keys("f13").is_none());
        // 정규화를 통과한 조합은 항상 키로 바뀐다.
        for chord in ["tab", "shift+tab", "primary+f", "alt+left", "ctrl+shift+pagedown", "enter", "space", "escape", "home"] {
            assert!(is_chord(chord) && chord_keys(chord).is_some(), "{chord}");
        }
    }

    #[test]
    fn type_units_handle_newlines_tabs_and_surrogates() {
        assert_eq!(
            type_units("a\r\nb\tc"),
            vec![TypeUnit::Units(vec![0x61]), TypeUnit::Enter, TypeUnit::Units(vec![0x62]), TypeUnit::Tab, TypeUnit::Units(vec![0x63])]
        );
        assert_eq!(type_units("😀"), vec![TypeUnit::Units(vec![0xD83D, 0xDE00])]);
        assert_eq!(type_units("가"), vec![TypeUnit::Units(vec![0xAC00])]);
        assert!(type_units("\r").is_empty());
    }

    #[test]
    fn shortcut_aliases_and_spacing_normalize() {
        assert_eq!(normalize_shortcut("Cmd + Shift + T"), "primary+shift+t");
        assert_eq!(normalize_shortcut("Return"), "enter");
        assert_eq!(normalize_shortcut("Arrow Up"), "up");
        assert_eq!(normalize_shortcut("Page Down"), "pagedown");
        assert_eq!(normalize_shortcut("ctrl+minus"), "ctrl+-");
        assert_eq!(normalize_shortcut("Win+E"), "meta+e");
        // 빈 조각은 남는다
        assert_eq!(normalize_shortcut("+delete"), "+delete");
        assert_eq!(normalize_shortcut("ctrl++a"), "ctrl++a");
        assert!(is_chord("primary+shift+t"));
        assert!(is_chord("enter"));
        assert!(!is_chord("+delete"));
        assert!(!is_chord("ctrl++a"));
        assert!(!is_chord("ctrl+shift+alt+meta+primary+a"));
    }
}
