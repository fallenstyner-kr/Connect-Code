//! 승인이 필요한가의 판정 — opensky app/controls/guard.js `needsReview` 를 옮겼다(MIT).
//! 이 모듈의 순수 부분만 P2a 에 있다. 카드·대기는 P2c.
use super::contract::{Action, Batch, Step};
use super::effect::Kind;
use super::driver::{Control, Role};
use super::geometry;
use super::guard::{Binding, BoundTarget};
use crate::config::Language;
use crate::i18n::pick;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskBefore {
    /// 중요한 것만 묻는다(기본).
    Matters,
    /// 거의 모든 동작 전에 묻는다.
    Every,
}

impl AskBefore {
    /// 설정 `desktop.askBefore` 값. 모르는 값은 기본(`Matters`)이 아니라 더 많이 묻는 쪽(`Every`)으로 둔다.
    pub fn from_setting(value: &str) -> AskBefore {
        match value {
            "matters" => AskBefore::Matters,
            _ => AskBefore::Every,
        }
    }
}

/// opensky `guard.js:13` `safeKey` — 이동·탭 이동·확대 같은 키는 묻지 않는다.
static SAFE_KEY: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(?:tab|shift\+tab|escape|left|right|up|down|home|end|pageup|pagedown|primary\+[lfta=\-1-9]|ctrl\+(?:shift\+)?tab)$")
        .expect("고정 정규식")
});

/// 이 단계 자체가 확인을 받아야 하는가.
///
/// `click_safe` 는 클릭·더블클릭 단계에서만 뜻이 있다 — UI Automation 이 대상을 읽었고, 이름이 위험하지 않고,
/// 컨트롤 중심의 일반 버튼일 때만 `true` 다(`click_is_safe`). 읽지 못했으면 무엇이 눌리는지 모르므로 `Matters` 에서도 묻는다.
/// 오른쪽 클릭은 메뉴를 여는 동작이라 읽혀도 항상 묻는다.
pub fn step_needs_review(step: &Step, kind: Option<Kind>, ask: AskBefore, click_safe: bool) -> bool {
    if kind.is_some() {
        return true;
    }
    match ask {
        AskBefore::Every => !matches!(step.action, Action::Move | Action::Wait | Action::Scroll | Action::Label | Action::Box | Action::Line),
        AskBefore::Matters => match step.action {
            Action::Click | Action::DoubleClick => !click_safe,
            Action::RightClick => true,
            Action::Type => true,
            Action::Press => !SAFE_KEY.is_match(step.text.as_deref().unwrap_or("")),
            // `open` 은 허용 목록 앱만 실행하고, 실행 뒤 연 앱을 기다린다(ACT-12).
            Action::Open | Action::Move | Action::Wait | Action::Scroll | Action::Label | Action::Box | Action::Line => false,
        },
    }
}

/// 묶음이 카드를 띄워야 하는가 — 한 단계라도 그렇다면 묶음 전체를 한 번에 묻는다.
pub fn batch_needs_review(steps: &[(Step, Option<Kind>, bool)], ask: AskBefore) -> bool {
    steps.iter().any(|(step, kind, click_safe)| step_needs_review(step, *kind, ask, *click_safe))
}

/// 클릭이 "읽힌 일반 버튼의 중심" 인가 (opensky `guard.js centerButton`). 모델이 버튼 가장자리를 누르려 하면
/// 다른 컨트롤이 겹칠 수 있으므로 격자 단위 ±1 이내여야 한다. 스위치·링크·체크박스·탭 등은 일반 버튼이 아니다.
pub fn click_is_safe(step: &Step, binding: &Binding, index: usize) -> bool {
    if !matches!(step.action, Action::Click | Action::DoubleClick) {
        return false;
    }
    let target: Option<&BoundTarget> = binding.targets.iter().find(|t| t.step == index);
    // 브라우저·Electron 의 컨트롤 이름은 웹 페이지가 정한다 — 이름을 믿고 카드를 생략하지 않는다.
    if target.and_then(|t| t.window.as_ref()).is_some_and(|w| super::effect::names_come_from_content(&w.exe)) {
        return false;
    }
    let (Some(control), Some((gx, gy))) = (target.and_then(|t| t.control.as_ref()), step.at) else { return false };
    centered_on_button(control, &binding.display.grid, (gx, gy))
}

fn centered_on_button(control: &Control, display: &super::driver::Rect, at: (f64, f64)) -> bool {
    if control.role != Role::Button {
        return false;
    }
    geometry::to_grid(display, control.center).is_some_and(|(cx, cy)| (cx - at.0).abs() <= 1.0 && (cy - at.1).abs() <= 1.0)
}

// ───────────────────────── 승인 카드 ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardStep {
    /// 1부터 센 단계 번호(묶음 전체 기준).
    pub index: usize,
    pub label: String,
    pub detail: String,
    pub kind: Option<Kind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub request_id: String,
    pub window_title: String,
    pub window_exe: String,
    pub steps: Vec<CardStep>,
    /// 첫 클릭 지점 주변 패치(축소 없음, 240×108 내외) — 메모리만, 디스크에 쓰지 않는다.
    pub preview_png_b64: Option<String>,
    /// 판정 사유 ("결제", "삭제" 등) — UI 언어.
    pub why: Vec<String>,
    pub timeout_ms: u64,
    /// 호스트가 승인 직후 앞으로 가져올 창.
    pub target_hwnd: Option<isize>,
}

/// ASK-4: 입력할 글을 보이게 — 줄바꿈 `⏎`, 탭 `⇥`, 앞뒤 공백 `·`, 폭 없는 문자·양방향 제어문자는 `⟨U+XXXX⟩`.
pub fn visible_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let first = chars.iter().position(|c| !c.is_whitespace());
    let last = chars.iter().rposition(|c| !c.is_whitespace());
    let mut out = String::with_capacity(text.len());
    for (i, c) in chars.iter().enumerate() {
        let on_edge = match (first, last) {
            (Some(f), Some(l)) => i < f || i > l,
            _ => true, // 공백뿐인 글은 전부 가장자리다
        };
        match *c {
            '\n' => out.push_str("⏎\n"),
            '\t' => out.push('⇥'),
            '\r' => {}
            ' ' if on_edge => out.push('·'),
            c if is_invisible(c) => out.push_str(&format!("⟨U+{:04X}⟩", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 카드에 보일 창 제목 — 창 제목은 앱·웹 페이지가 정한다. 줄바꿈·탭·제어문자는 공백 하나로, 폭 없는 문자와
/// 양방향 제어문자는 `⟨U+XXXX⟩` 로 바꿔 `제목 (exe)` 줄의 순서와 내용을 속이지 못하게 하고, 120자로 줄인다.
pub fn visible_title(title: &str) -> String {
    const MAX_CHARS: usize = 120;
    let mut out = String::with_capacity(title.len().min(MAX_CHARS * 4));
    let mut pending_space = false;
    for c in title.chars() {
        if c.is_control() || c.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        if is_hidden_format(c) {
            out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
        } else {
            out.push(c);
        }
    }
    if out.chars().count() > MAX_CHARS {
        let mut cut: String = out.chars().take(MAX_CHARS).collect();
        cut.push('…');
        return cut;
    }
    out
}

fn is_invisible(c: char) -> bool {
    c == '\u{00A0}' || is_hidden_format(c)
}

/// 화면에 보이지 않으면서 글의 뜻이나 방향을 바꾸는 문자 — 폭 없는 문자·양방향 제어·BOM·줄/문단 구분자.
/// 글자 판정(`effect::named`)을 빗겨 가게 하거나 카드 문구를 속이는 데 쓰인다. NBSP 는 보통 공백이라 여기에 넣지 않는다.
pub fn is_hidden_format(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFEFF | 0xFFA0
        | 0xFFF9..=0xFFFB | 0xE0000..=0xE0FFF)
}

/// 컨트롤 이름에서 못 믿을 글자 — 위의 것에 이체자 선택자를 더한다. 카드에 보일 글에서는 그림 글자의 일부라 따로 표시하지 않는다.
pub fn hides_in_a_name(c: char) -> bool {
    is_hidden_format(c) || matches!(c as u32, 0xFE00..=0xFE0F)
}

fn kind_label(lang: Language, kind: Kind) -> String {
    match kind {
        Kind::Pay => pick(lang, "결제", "Payment"),
        Kind::Delete => pick(lang, "삭제", "Delete"),
        Kind::Run => pick(lang, "실행", "Run"),
        Kind::Send => pick(lang, "전송", "Send"),
        Kind::Record => pick(lang, "녹화", "Record"),
        Kind::Move => pick(lang, "이동", "Move"),
        Kind::Agree => pick(lang, "동의", "Agree"),
        Kind::Unknown => pick(lang, "알 수 없는 동작", "Unknown effect"),
    }
}

/// `primary+shift+s` → `Ctrl+Shift+S` — 사람이 읽기 좋게.
fn pretty_chord(chord: &str) -> String {
    chord
        .split('+')
        .map(|part| match part {
            "primary" | "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            "meta" => "Win".to_string(),
            "pageup" => "PageUp".to_string(),
            "pagedown" => "PageDown".to_string(),
            single if single.chars().count() == 1 => single.to_uppercase(),
            word => {
                let mut chars = word.chars();
                chars.next().map(|f| f.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn step_label(lang: Language, action: Action) -> String {
    match action {
        Action::Click => pick(lang, "클릭", "Click"),
        Action::DoubleClick => pick(lang, "더블클릭", "Double-click"),
        Action::RightClick => pick(lang, "오른쪽 클릭", "Right-click"),
        Action::Move => pick(lang, "포인터 이동", "Move pointer"),
        Action::Scroll => pick(lang, "스크롤", "Scroll"),
        Action::Press => pick(lang, "키 누르기", "Press"),
        Action::Type => pick(lang, "입력", "Type"),
        Action::Open => pick(lang, "앱 열기", "Open"),
        Action::Wait => pick(lang, "대기", "Wait"),
        Action::Label => pick(lang, "화면에 글 표시", "Show label"),
        Action::Box => pick(lang, "화면에 상자 표시", "Show box"),
        Action::Line => pick(lang, "화면에 선 표시", "Show line"),
    }
}

fn role_label(lang: Language, role: Role) -> String {
    match role {
        Role::Button => pick(lang, "버튼", "button"),
        Role::Switch => pick(lang, "스위치", "switch"),
        Role::Link => pick(lang, "링크", "link"),
        Role::Checkbox => pick(lang, "체크박스", "checkbox"),
        Role::Tab => pick(lang, "탭", "tab"),
        Role::Radio => pick(lang, "라디오", "radio"),
        Role::MenuItem => pick(lang, "메뉴 항목", "menu item"),
    }
    .to_string()
}

/// `‘저장’ 버튼 (켜짐 → 꺼짐)` — 컨트롤을 읽었을 때 위치 대신 보인다. 이름은 앱이 정한 글이다(화면에는 `textContent` 로만 넣는다).
fn control_detail(lang: Language, control: &Control, will_toggle: Option<bool>) -> String {
    let base = format!("‘{}’ {}", visible_text(&control.name), role_label(lang, control.role));
    match (control.state, will_toggle) {
        (Some(now), Some(next)) => {
            let word = |on: bool| if on { pick(lang, "켜짐", "on") } else { pick(lang, "꺼짐", "off") };
            format!("{base} ({} → {})", word(now), word(next))
        }
        _ => base,
    }
}

fn step_detail(lang: Language, step: &Step, window: Option<&str>, control: Option<&Control>) -> String {
    let at = step.at.map(|(x, y)| format!("({}, {})", x.round() as i64, y.round() as i64));
    let with_window = |base: String| match window.filter(|w| !w.is_empty()) {
        Some(w) => format!("{base} · {w}"),
        None => base,
    };
    match step.action {
        Action::Click | Action::DoubleClick => match control {
            Some(c) => with_window(control_detail(lang, c, crate::desktop::runner::expected_state(c))),
            None => with_window(at.unwrap_or_default()),
        },
        Action::RightClick | Action::Move => with_window(at.unwrap_or_default()),
        Action::Scroll => {
            let dy = step.dy.unwrap_or(0);
            let direction = if dy >= 0 { pick(lang, "아래로", "down") } else { pick(lang, "위로", "up") };
            let amount = dy.unsigned_abs();
            let base = format!("{direction} {amount}");
            match at {
                Some(at) => with_window(format!("{base} @ {at}")),
                None => base,
            }
        }
        Action::Press => pretty_chord(step.text.as_deref().unwrap_or("")),
        // 입력할 글은 줄이지 않는다 — 사람이 승인하는 것은 실제로 나갈 글이다.
        Action::Type => visible_text(step.text.as_deref().unwrap_or("")),
        Action::Open => step.text.clone().unwrap_or_default(),
        Action::Label => visible_text(step.text.as_deref().unwrap_or("")),
        Action::Box | Action::Line => with_window(at.unwrap_or_default()),
        Action::Wait => format!("{}{}", step.seconds.unwrap_or(0.0), pick(lang, "초", " s")),
    }
}

/// 카드 내용을 조립한다. `from` 이후 단계만 보인다(재승인 라운드).
pub fn build_card(batch: &Batch, kinds: &[Option<Kind>], binding: &Binding, from: usize, lang: Language, timeout_ms: u64) -> Card {
    let first_window = binding
        .foreground
        .as_ref()
        .or_else(|| binding.targets.iter().find_map(|t| t.window.as_ref()));
    let steps = batch
        .steps
        .iter()
        .enumerate()
        .skip(from)
        .map(|(i, step)| {
            let target = binding.targets.iter().find(|t| t.step == i);
            let window = target.and_then(|t| t.window.as_ref()).map(|w| w.exe.as_str());
            CardStep {
                index: i + 1,
                label: step_label(lang, step.action),
                detail: step_detail(lang, step, window, target.and_then(|t| t.control.as_ref())),
                kind: kinds.get(i).copied().flatten(),
            }
        })
        .collect::<Vec<_>>();
    let mut why: Vec<String> = Vec::new();
    for step in &steps {
        if let Some(kind) = step.kind {
            let label = kind_label(lang, kind);
            if !why.contains(&label) {
                why.push(label);
            }
        }
    }
    let preview_png_b64 = binding
        .targets
        .iter()
        .find(|t| t.step >= from && matches!(batch.steps[t.step].action, Action::Click | Action::DoubleClick | Action::RightClick))
        .and_then(|t| patch_png_b64(t.patch.width, t.patch.height, &t.pixels));
    Card {
        request_id: uuid::Uuid::new_v4().simple().to_string(),
        window_title: first_window.map(|w| visible_title(&w.title)).unwrap_or_default(),
        window_exe: first_window.map(|w| w.exe.clone()).unwrap_or_default(),
        steps,
        preview_png_b64,
        why,
        timeout_ms,
        target_hwnd: first_window.map(|w| w.hwnd),
    }
}

fn patch_png_b64(width: i32, height: i32, bgra: &[u8]) -> Option<String> {
    use base64::Engine as _;
    if width <= 0 || height <= 0 || bgra.len() != width as usize * height as usize * 4 {
        return None;
    }
    let rgb: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let png = crate::cowork::encode_png_rgb(width as u32, height as u32, &rgb, crate::cowork::PngFilter::None, flate2::Compression::fast()).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(png))
}

/// 엔진 이벤트(`permission-request`) 로. **`input` 에는 원본 단계(특히 입력 글자)를 넣지 않는다** — `input` 은 기존 카드의
/// JSON 덤프와 여러 로그 경로로 흘러간다. 사람이 볼 내용은 `desktop.steps` 에만 둔다.
pub fn card_event(card: &Card, lang: Language) -> Value {
    let steps: Vec<Value> = card
        .steps
        .iter()
        .map(|s| json!({ "index": s.index, "label": s.label, "detail": s.detail, "kind": s.kind.map(Kind::name) }))
        .collect();
    let target = match (card.window_title.is_empty(), card.window_exe.is_empty()) {
        (_, true) => pick(lang, "대상 창 없음", "no target window"),
        _ => format!("{} ({})", card.window_title, card.window_exe),
    };
    let why = if card.why.is_empty() { String::new() } else { format!("[{}] ", card.why.join(" · ")) };
    let reason = match lang {
        Language::Ko => format!("{why}데스크톱 입력 {}단계 — {target}", card.steps.len()),
        _ => format!("{why}Desktop input, {} step(s) — {target}", card.steps.len()),
    };
    json!({
        "type": "permission-request",
        "requestId": card.request_id,
        "tool": super::ACT,
        "reason": reason,
        "input": { "steps": card.steps.len() },
        "critical": true,
        "cannotRemember": true,
        "timeoutMs": card.timeout_ms,
        "desktop": {
            "window": { "title": card.window_title, "exe": card.window_exe },
            "steps": steps,
            "why": card.why,
            "preview": card.preview_png_b64.as_ref().map(|b| format!("data:image/png;base64,{b}")),
            "targetHwnd": card.target_hwnd,
        }
    })
}

/// 단계마다 위험 종류를 판정한다 — 선언·키·앱, 그리고 클릭이면 UI Automation 이 읽은 컨트롤 이름.
/// 키 단계의 앱은 묶음 앞 창, 없으면 가장 최근에 클릭한 지점의 창이다.
pub fn classify_batch(batch: &Batch, binding: &Binding) -> Vec<Option<Kind>> {
    use super::effect::{classify, Facts};
    let mut app: Option<&str> = binding.foreground.as_ref().map(|w| w.exe.as_str());
    // `open` 뒤의 키는 연 앱으로 간다 — 목록의 앱은 실행 파일 이름을 알고, 모르는 앱은 `None`(= 더 많이 묻는 쪽)으로 둔다.
    // 라벨만 정한다: Press·Type 은 `matters` 에서도 항상 묻는다.
    batch
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let target = binding.targets.iter().find(|t| t.step == i);
            if matches!(step.action, Action::Click | Action::DoubleClick | Action::RightClick) {
                if let Some(window) = target.and_then(|t| t.window.as_ref()) {
                    app = Some(window.exe.as_str());
                }
            }
            if step.action == Action::Open {
                app = step.text.as_deref().and_then(super::contract::normalize_app).and_then(|(_, known)| opened_exe(known));
            }
            let control_name = target.and_then(|t| t.control.as_ref()).map(|c| c.name.as_str());
            classify(step, &Facts { control_name, app_id: app })
        })
        .collect()
}

/// 목록의 앱을 열면 앞으로 오는 프로그램의 실행 파일 이름 — 키 단계의 위험 라벨에만 쓴다. 모르면 `None`.
fn opened_exe(app: super::contract::KnownApp) -> Option<&'static str> {
    use super::contract::KnownApp as A;
    match app {
        A::Chrome => Some("chrome.exe"),
        A::Edge => Some("msedge.exe"),
        A::Word => Some("WINWORD.EXE"),
        A::Excel => Some("EXCEL.EXE"),
        A::VsCode => Some("Code.exe"),
        A::Calculator => Some("CalculatorApp.exe"),
        A::Notepad => Some("Notepad.exe"),
        A::Files | A::Folder(_) => Some("explorer.exe"),
        A::Slack => Some("slack.exe"),
        A::Teams => Some("ms-teams.exe"),
        A::WhatsApp => Some("WhatsApp.exe"),
        A::Calendar | A::Mail | A::Browser | A::Settings | A::Music | A::Camera => None,
    }
}

/// 카드 응답 해석 — 기억 플래그(`remember`, `rememberForRun`)는 무시한다. 이번 묶음 하나만 허용한다 (ASK-3).
pub fn decide(answer: &crate::p16_admission::InteractionAnswer) -> bool {
    answer.approved.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::contract::Declared;

    fn step(action: Action, text: Option<&str>) -> Step {
        Step { action, at: None, text: text.map(str::to_string), dy: Some(3), seconds: Some(1.0), size: None, declared: Declared::None }
    }

    #[test]
    fn matters_asks_unreadable_clicks_and_always_right_clicks() {
        for action in [Action::Click, Action::DoubleClick, Action::RightClick] {
            assert!(step_needs_review(&step(action, None), None, AskBefore::Matters, false), "읽지 못한 클릭은 묻는다 {action:?}");
        }
        for action in [Action::Click, Action::DoubleClick] {
            assert!(!step_needs_review(&step(action, None), None, AskBefore::Matters, true), "읽힌 안전한 버튼 클릭은 묻지 않는다");
            assert!(step_needs_review(&step(action, None), None, AskBefore::Every, true), "every 는 읽혀도 묻는다");
            assert!(step_needs_review(&step(action, None), Some(Kind::Delete), AskBefore::Matters, true), "위험 이름은 묻는다");
        }
        assert!(step_needs_review(&step(Action::RightClick, None), None, AskBefore::Matters, true), "오른쪽 클릭은 읽혀도 묻는다");
    }

    #[test]
    fn window_titles_cannot_reorder_or_hide_the_card_line() {
        assert_eq!(visible_title("Inbox\n(notepad.exe)\tmail"), "Inbox (notepad.exe) mail", "줄바꿈·탭은 공백 하나");
        assert_eq!(visible_title("A\u{202E}evil\u{200B}B"), "A⟨U+202E⟩evil⟨U+200B⟩B", "방향 제어·폭 없는 문자는 눈에 보이게");
        assert_eq!(visible_title("A\u{00AD}B\u{3164}C"), "A⟨U+00AD⟩B⟨U+3164⟩C");
        assert_eq!(visible_title("\u{2714}\u{FE0F} Done"), "\u{2714}\u{FE0F} Done", "그림 글자는 그대로 보인다");
        assert_eq!(visible_title("   padded   "), "padded");
        let long = "x".repeat(300);
        let shown = visible_title(&long);
        assert_eq!(shown.chars().count(), 121, "120자 + 줄임표");
        assert!(shown.ends_with('…'));
        assert_eq!(visible_title(""), "");
    }

    #[test]
    fn matters_skips_tab_and_arrows() {
        for key in ["tab", "shift+tab", "escape", "left", "right", "up", "down", "home", "end", "pageup", "pagedown", "primary+f", "primary+t", "primary+9", "ctrl+tab", "ctrl+shift+tab"] {
            assert!(!step_needs_review(&step(Action::Press, Some(key)), None, AskBefore::Matters, false), "{key}");
        }
        for key in ["enter", "delete", "primary+w", "primary+q", "primary+shift+t", "meta+r"] {
            assert!(step_needs_review(&step(Action::Press, Some(key)), None, AskBefore::Matters, false), "{key}");
        }
    }

    #[test]
    fn matters_asks_for_typing() {
        assert!(step_needs_review(&step(Action::Type, Some("hello")), None, AskBefore::Matters, false));
    }

    #[test]
    fn every_asks_open_but_not_scroll() {
        assert!(step_needs_review(&step(Action::Open, Some("files")), None, AskBefore::Every, false));
        assert!(!step_needs_review(&step(Action::Open, Some("files")), None, AskBefore::Matters, false));
        for action in [Action::Scroll, Action::Move, Action::Wait] {
            assert!(!step_needs_review(&step(action, None), None, AskBefore::Every, false), "{action:?}");
        }
        assert!(step_needs_review(&step(Action::Press, Some("tab")), None, AskBefore::Every, false));
    }

    #[test]
    fn any_kind_forces_review_even_for_scroll() {
        for ask in [AskBefore::Matters, AskBefore::Every] {
            assert!(step_needs_review(&step(Action::Scroll, None), Some(Kind::Delete), ask, false));
        }
    }

    #[test]
    fn batch_asks_when_any_step_does() {
        let quiet = (step(Action::Scroll, None), None, false);
        let loud = (step(Action::Type, Some("x")), None, false);
        assert!(!batch_needs_review(&[quiet.clone(), quiet.clone()], AskBefore::Matters));
        assert!(batch_needs_review(&[quiet, loud], AskBefore::Matters));
        assert!(!batch_needs_review(&[], AskBefore::Every));
    }

    fn control_binding(name: &str, role: Role) -> (Binding, Batch) {
        use crate::desktop::driver::fake::{FakeDriver, FakeScript};
        let script: FakeScript = serde_json::from_str(&format!(
            r#"{{"display":{{"primary":[0,0,1000,1000]}},
                "windows":[{{"hwnd":2,"pid":20,"exe":"notepad.exe","title":"Untitled","rect":[0,0,1000,1000]}}],
                "foreground":[{{"at":0,"value":2}}],
                "controls":[{{"id":"c1","rect":[650,150,100,100],"role":"{}","name":"{name}","state":false}}]}}"#,
            match role {
                Role::Button => "button",
                Role::Switch => "switch",
                _ => "checkbox",
            }
        ))
        .unwrap();
        let driver = FakeDriver::new(script);
        let batch = crate::desktop::contract::parse(&json!({ "steps": [
            { "action": "click", "x": 700, "y": 200, "effect": "none" },
            { "action": "click", "x": 701, "y": 200, "effect": "none" },
            { "action": "click", "x": 720, "y": 200, "effect": "none" },
            { "action": "right_click", "x": 700, "y": 200, "effect": "none" }
        ] }))
        .unwrap();
        (crate::desktop::guard::bind(&batch, &driver).unwrap(), batch)
    }

    #[test]
    fn named_safe_center_button_does_not_ask() {
        let (binding, batch) = control_binding("OK", Role::Button);
        assert!(click_is_safe(&batch.steps[0], &binding, 0), "중심");
        assert!(click_is_safe(&batch.steps[1], &binding, 1), "격자 ±1 이내");
    }

    #[test]
    fn button_off_center_asks() {
        let (binding, batch) = control_binding("OK", Role::Button);
        assert!(!click_is_safe(&batch.steps[2], &binding, 2), "중심에서 20격자 벗어남");
        assert!(!click_is_safe(&batch.steps[3], &binding, 3), "오른쪽 클릭은 이 규칙 밖");
    }

    #[test]
    fn browser_and_electron_buttons_are_never_safe_because_the_page_names_them() {
        for exe in ["chrome.exe", "msedge.exe", "Code.exe"] {
            let (mut binding, batch) = control_binding("OK", Role::Button);
            binding.targets.iter_mut().filter_map(|t| t.window.as_mut()).for_each(|w| w.exe = exe.to_string());
            assert!(!click_is_safe(&batch.steps[0], &binding, 0), "{exe}: 이름을 페이지가 정하므로 카드를 생략하지 않는다");
        }
        let (binding, batch) = control_binding("OK", Role::Button);
        assert!(click_is_safe(&batch.steps[0], &binding, 0), "일반 앱은 그대로");
    }

    #[test]
    fn a_disguised_name_still_asks_and_the_card_shows_it_openly() {
        // 전각으로 쓴 삭제 — 접어서 판정한다.
        let (binding, batch) = control_binding("ＤＥＬＥＴＥ", Role::Button);
        assert_eq!(classify_batch(&batch, &binding)[0], Some(Kind::Delete));
        // 이름에 숨은 문자가 있으면(UIA 가 걸러 못 읽은 것이 정상이지만) 카드에는 드러나게 쓴다.
        let (binding, batch) = control_binding("Save\u{200b}", Role::Button);
        let card = build_card(&batch, &classify_batch(&batch, &binding), &binding, 0, crate::config::Language::En, 5_000);
        assert!(card.steps[0].detail.contains("⟨U+200B⟩"), "{}", card.steps[0].detail);
    }

    #[test]
    fn switches_and_checkboxes_are_not_plain_buttons() {
        for role in [Role::Switch, Role::Checkbox] {
            let (binding, batch) = control_binding("Dark mode", role);
            assert!(!click_is_safe(&batch.steps[0], &binding, 0), "{role:?}");
        }
    }

    #[test]
    fn unreadable_target_is_never_safe() {
        let (mut binding, batch) = control_binding("OK", Role::Button);
        binding.targets.iter_mut().for_each(|t| t.control = None);
        assert!(!click_is_safe(&batch.steps[0], &binding, 0));
    }

    #[test]
    fn named_delete_button_asks_and_harmless_names_do_not() {
        let (binding, batch) = control_binding("Delete", Role::Button);
        let kinds = classify_batch(&batch, &binding);
        assert_eq!(kinds[0], Some(Kind::Delete));
        assert_eq!(kinds[3], None, "오른쪽 클릭은 이름 판정에서 빠진다");
        let (binding, batch) = control_binding("Order history", Role::Button);
        assert_eq!(classify_batch(&batch, &binding)[0], None);
        let (binding, batch) = control_binding("결제하기", Role::Button);
        assert_eq!(classify_batch(&batch, &binding)[0], Some(Kind::Pay));
    }

    #[test]
    fn card_shows_the_control_name_and_the_toggle_direction() {
        let (binding, batch) = control_binding("Dark mode", Role::Switch);
        let kinds = classify_batch(&batch, &binding);
        let card = build_card(&batch, &kinds, &binding, 0, crate::config::Language::En, 5_000);
        assert_eq!(card.steps[0].detail, "‘Dark mode’ switch (off → on) · notepad.exe");
        let (binding, batch) = control_binding("OK", Role::Button);
        let card = build_card(&batch, &classify_batch(&batch, &binding), &binding, 0, crate::config::Language::En, 5_000);
        assert_eq!(card.steps[0].detail, "‘OK’ button · notepad.exe");
        assert_eq!(card.steps[3].detail, "(700, 200) · notepad.exe", "오른쪽 클릭은 위치로 보인다");
    }

    fn card_of(steps: serde_json::Value, from: usize) -> (Card, Batch) {
        use crate::desktop::driver::fake::{FakeDriver, FakeScript};
        let script: FakeScript = serde_json::from_str(
            r#"{"display":{"primary":[0,0,1000,1000]},
                "windows":[{"hwnd":7,"pid":2,"exe":"notepad.exe","title":"Untitled - Notepad","rect":[0,0,1000,1000]}],
                "foreground":[{"at":0,"value":7}],"focus":[{"at":0,"value":8}]}"#,
        )
        .unwrap();
        let driver = FakeDriver::new(script);
        let batch = crate::desktop::contract::parse(&json!({ "steps": steps })).unwrap();
        let binding = crate::desktop::guard::bind_from(&batch, &driver, from).unwrap();
        let kinds: Vec<Option<Kind>> = batch.steps.iter().map(|s| (s.declared != Declared::None).then_some(Kind::Delete)).collect();
        (build_card(&batch, &kinds, &binding, from, Language::En, 24_000), batch)
    }

    #[test]
    fn visible_text_marks_newline_tab_and_edges() {
        assert_eq!(visible_text(" a\tb\n"), "·a⇥b⏎\n");
        assert_eq!(visible_text("x  "), "x··");
        assert_eq!(visible_text("a b"), "a b");
        assert_eq!(visible_text("  "), "··");
        assert_eq!(visible_text("a\r\nb"), "a⏎\nb");
    }

    #[test]
    fn visible_text_reveals_zero_width_space() {
        assert_eq!(visible_text("a\u{200B}b"), "a⟨U+200B⟩b");
        assert_eq!(visible_text("\u{202E}evil"), "⟨U+202E⟩evil");
        assert_eq!(visible_text("a\u{FEFF}"), "a⟨U+FEFF⟩");
        assert_eq!(visible_text("a\u{00A0}b"), "a⟨U+00A0⟩b");
    }

    #[test]
    fn card_lists_every_step_with_the_full_typed_text() {
        let long = "x".repeat(400);
        let (card, _) = card_of(json!([
            { "action": "type", "text": long, "effect": "none" },
            { "action": "press", "text": "primary+shift+s", "effect": "delete" }
        ]), 0);
        assert_eq!(card.steps.len(), 2);
        assert_eq!(card.steps[0].detail.chars().count(), 400, "입력 글자는 줄이지 않는다");
        assert_eq!(card.steps[1].detail, "Ctrl+Shift+S");
        assert_eq!(card.steps[1].kind, Some(Kind::Delete));
        assert_eq!(card.why, vec!["Delete".to_string()]);
        assert_eq!((card.window_title.as_str(), card.window_exe.as_str()), ("Untitled - Notepad", "notepad.exe"));
        assert_eq!(card.target_hwnd, Some(7));
    }

    #[test]
    fn card_event_has_no_raw_typed_text_in_input() {
        let (card, _) = card_of(json!([{ "action": "type", "text": "hunter2-secret", "effect": "none" }]), 0);
        let event = card_event(&card, Language::En);
        assert!(!event["input"].to_string().contains("hunter2"), "{}", event["input"]);
        assert_eq!(event["input"], json!({ "steps": 1 }));
        // 사람이 보는 구역에는 있다.
        assert!(event["desktop"]["steps"][0]["detail"].as_str().unwrap().contains("hunter2-secret"));
        assert!(!event["reason"].as_str().unwrap().contains("hunter2"));
    }

    #[test]
    fn card_event_is_critical_and_cannot_remember() {
        let (card, _) = card_of(json!([{ "action": "wait", "seconds": 1, "effect": "none" }]), 0);
        let event = card_event(&card, Language::Ko);
        assert_eq!(event["critical"], true);
        assert_eq!(event["cannotRemember"], true);
        assert_eq!(event["timeoutMs"], 24_000);
        assert_eq!(event["tool"], "desktop_act");
        assert!(event["reason"].as_str().unwrap().contains("데스크톱 입력 1단계"));
    }

    #[test]
    fn reapproval_card_shows_only_the_remaining_steps_with_original_numbers() {
        let (card, _) = card_of(json!([
            { "action": "wait", "seconds": 1, "effect": "none" },
            { "action": "click", "x": 500, "y": 500, "effect": "none" },
            { "action": "scroll", "dy": 5, "effect": "none" }
        ]), 1);
        assert_eq!(card.steps.iter().map(|s| s.index).collect::<Vec<_>>(), vec![2, 3]);
        assert!(card.preview_png_b64.is_some(), "클릭 지점 미리보기");
    }

    #[test]
    fn decide_ignores_remember_flags() {
        use crate::p16_admission::{InteractionAnswer, InteractionKind};
        let answer = |approved, run| InteractionAnswer {
            kind: InteractionKind::Permission,
            approved: Some(approved),
            answer: None,
            remember_for_run: Some(run),
            remember: Some(run),
            reason: None,
        };
        assert!(decide(&answer(true, true)));
        assert!(!decide(&answer(false, true)));
    }

    #[test]
    fn unknown_setting_value_asks_more_not_less() {
        assert_eq!(AskBefore::from_setting("matters"), AskBefore::Matters);
        assert_eq!(AskBefore::from_setting("every"), AskBefore::Every);
        assert_eq!(AskBefore::from_setting("never"), AskBefore::Every, "D-5: '묻지 않음' 모드는 없다");
    }

    fn bound(exe: &str, steps: serde_json::Value) -> (Batch, Binding) {
        use crate::desktop::driver::fake::{FakeDriver, FakeScript};
        let script: FakeScript = serde_json::from_value(json!({
            "display": { "primary": [0, 0, 1000, 1000] },
            "windows": [{ "hwnd": 2, "pid": 20, "exe": exe, "rect": [0, 0, 1000, 1000] }],
            "foreground": [{ "at": 0, "value": 2 }],
        }))
        .unwrap();
        let driver = FakeDriver::new(script);
        let batch = crate::desktop::contract::parse(&json!({ "steps": steps })).unwrap();
        let binding = crate::desktop::guard::bind(&batch, &driver).unwrap();
        (batch, binding)
    }

    #[test]
    fn classify_batch_uses_the_foreground_app_for_keys() {
        let (batch, binding) = bound("WindowsTerminal.exe", json!([{ "action": "press", "text": "enter", "effect": "none" }]));
        assert_eq!(classify_batch(&batch, &binding), vec![Some(Kind::Run)]);
        let (batch, binding) = bound("notepad.exe", json!([{ "action": "press", "text": "enter", "effect": "none" }]));
        assert_eq!(classify_batch(&batch, &binding), vec![None]);
    }

    #[test]
    fn classify_batch_follows_the_last_clicked_window() {
        // 클릭이 키보다 앞서면 키 대상은 클릭한 창이다.
        let (batch, binding) = bound(
            "slack.exe",
            json!([{ "action": "click", "x": 500, "y": 500, "effect": "none" }, { "action": "press", "text": "enter", "effect": "none" }]),
        );
        assert_eq!(classify_batch(&batch, &binding), vec![None, Some(Kind::Send)]);
    }

    #[test]
    fn keys_after_open_are_labelled_for_the_opened_app() {
        // 메모장이 앞이어도 VS Code 를 열면 Enter 는 터미널일 수 있는 앱으로 간다 — 라벨은 연 앱 기준이다.
        let (batch, binding) = bound(
            "notepad.exe",
            json!([{ "action": "open", "text": "vscode", "effect": "none" }, { "action": "press", "text": "enter", "effect": "none" }]),
        );
        assert_eq!(classify_batch(&batch, &binding), vec![None, Some(Kind::Run)]);
        // 모르는 앱(브라우저는 실행 파일을 모른다)은 더 많이 묻는 쪽 라벨이다.
        let (batch, binding) = bound(
            "slack.exe",
            json!([{ "action": "open", "text": "settings", "effect": "none" }, { "action": "press", "text": "enter", "effect": "none" }]),
        );
        assert_eq!(classify_batch(&batch, &binding), vec![None, Some(Kind::Unknown)]);
    }

    #[test]
    fn declared_effect_survives_classification() {
        let (batch, binding) = bound("notepad.exe", json!([{ "action": "click", "x": 10, "y": 10, "effect": "delete" }]));
        assert_eq!(classify_batch(&batch, &binding), vec![Some(Kind::Delete)]);
    }
}
