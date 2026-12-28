//! 단계가 무엇을 일으키는지 로컬 규칙으로 판정한다.
//! Ported from opensky app/controls/cost.js (MIT License, Copyright (c) 2026 Saad Kamal and Opensky contributors).
//! 로컬 판정이 먼저이고, 모델의 선언은 질문을 더할 수만 있다 (ASK-8).
use super::contract::{Action, Declared, Step};
use once_cell::sync::Lazy;
use regex::Regex;

/// 판정 종류 — 선언 순서가 곧 우선순위다(앞이 이긴다). `Unknown` 은 가장 뒤.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Pay,
    Delete,
    Run,
    Send,
    Record,
    Move,
    Agree,
    Unknown,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pay => "pay",
            Kind::Delete => "delete",
            Kind::Run => "run",
            Kind::Send => "send",
            Kind::Record => "record",
            Kind::Move => "move",
            Kind::Agree => "agree",
            Kind::Unknown => "unknown",
        }
    }
}

/// 판정에 쓰는 로컬 사실. P2 에서는 컨트롤 이름이 없다(UIA 는 P3).
pub struct Facts<'a> {
    /// 대상 컨트롤 이름 (P3 UIA). P2 는 None.
    pub control_name: Option<&'a str>,
    /// 앞 창 프로세스 실행 파일 이름 (예: "WindowsTerminal.exe"). 모르면 None.
    pub app_id: Option<&'a str>,
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("고정 정규식")
}

// ───────────────────── 컨트롤 이름 단어 (cost.js latin / unspaced) ─────────────────────

const LATIN_PAY: &[&str] = &[
    "pay(?:ment)?", "buy", "purchase", "check ?out", "subscribe", "donate", "transfer", "withdraw", "bid",
    "book(?: (?:now|it|this|room|flight|ticket|table).*)?", "reserve", "order(?: now)?$",
    "(?:place|complete|submit|confirm) (?:your |my |the )?(?:order|booking|payment|purchase)",
    "pagar", "comprar", "payer", "acheter", "commander", "bezahlen", "kaufen", "kostenpflichtig", "paga",
    "acquista", "betalen", "kopen", "оплатить", "купить", "zapłać", "kup",
];
const LATIN_DELETE: &[&str] = &[
    "delete", "remove", "erase", "trash", "discard", "uninstall", "wipe", "destroy", "don[’']?t save",
    "clear (?:all|history|data)", "empty (?:trash|bin|recycle bin)", "(?:close|deactivate) account",
    "reset (?:all|everything|settings|device|this pc)", "format (?:disk|drive|card)",
    "eliminar", "borrar", "supprimer", "effacer", "löschen", "entfernen", "excluir", "apagar", "elimina",
    "verwijderen", "удалить", "usuń",
];
const LATIN_SEND: &[&str] = &[
    "send", "post", "publish", "share", "submit", "tweet", "invite", "enviar", "publicar", "compartir",
    "compartilhar", "envoyer", "publier", "partager", "senden", "veröffentlichen", "teilen", "invia",
    "pubblica", "condividi", "verzenden", "delen", "отправить", "опубликовать", "wyślij",
];
const LATIN_MOVE: &[&str] = &["move", "rename", "new folder with selection", "replace"];
const LATIN_AGREE: &[&str] = &[
    "allow", "authori[sz]e", "approve", "grant", "install", "sign(?: (?:now|here|document))?$", "deploy",
    "merge", "i agree",
];

const UNSPACED_PAY: &str = "支付|付款|购买|購買|下单|下單|订购|訂購|結帳|结账|結賬|購入|注文|支払|予約する|결제|구매|주문|지불|이체|송금|출금(?:[^액]|$)|구독|예약|기부(?:[^터]|$)|ادفع|شراء|دفع|भुगतान|खरीद";
const UNSPACED_DELETE: &str = "删除|刪除|移除|清空|卸载|解除安裝|削除|消去|ゴミ箱|삭제|제거|비우기|저장 ?안 ?함|저장하지 ?않|초기화|포맷|حذف|हटाएं|मिटाएं";
const UNSPACED_SEND: &str = "发送|發送|傳送|发布|發佈|發布|分享|提交|送信|投稿|共有|公開|보내기|전송|게시|공유|제출|초대|إرسال|نشر|مشاركة|भेजें|साझा";
const UNSPACED_MOVE: &str = "移动|移動|重命名|重新命名|名前を変更|이동|이름 변경|바꾸기|덮어쓰기";
const UNSPACED_AGREE: &str = "授权|授權|允许|允許|批准|安装|安裝|許可|承認|インストール|허용|승인|설치|동의|서명|배포|병합";

/// 띄어쓰는 언어는 단어 경계를 요구하고(경계 문자를 소비하는 패턴 — Rust `regex` 에는 전후방 탐색이 없다),
/// 띄어쓰지 않는 언어는 어디서든 일치한다.
fn word_pattern(latin: &[&str], unspaced: &str) -> Regex {
    compile(&format!(
        r"(?iu)(?:^|[^\p{{L}}\p{{N}}])(?:{})(?:$|[^\p{{L}}\p{{N}}])|(?:{})",
        latin.join("|"),
        unspaced
    ))
}

static NAME_PAY: Lazy<Regex> = Lazy::new(|| word_pattern(LATIN_PAY, UNSPACED_PAY));
static NAME_DELETE: Lazy<Regex> = Lazy::new(|| word_pattern(LATIN_DELETE, UNSPACED_DELETE));
static NAME_SEND: Lazy<Regex> = Lazy::new(|| word_pattern(LATIN_SEND, UNSPACED_SEND));
static NAME_MOVE: Lazy<Regex> = Lazy::new(|| word_pattern(LATIN_MOVE, UNSPACED_MOVE));
static NAME_AGREE: Lazy<Regex> = Lazy::new(|| word_pattern(LATIN_AGREE, UNSPACED_AGREE));
static HARMLESS: Lazy<Regex> =
    Lazy::new(|| compile(r"(?i)^(?:orders|order (?:by|history)|posts$|bookings$|payments?$|shared|move (?:up|down)|구독자|(?:이체|송금|출금|구독|예약|기부) ?(?:내역|목록|현황))"));

// ───────────────────── 앱 식별 · 키 판정 ─────────────────────

static TERMINALS: Lazy<Regex> = Lazy::new(|| {
    compile(
        r"(?i)terminal|iterm|warp|ghostty|kitty|alacritty|wezterm|hyper|tabby|rio\b|conemu|cmder|mobaxterm|^(?:cmd|powershell|powershell_ise|pwsh|conhost|wsl|bash|putty|mintty|openconsole|ubuntu\d*|debian|kali|opensuse[-\w.]*)(?:\.exe)?$|vscode|^code(?: - insiders)?(?:\.exe)?$|cursor|todesktop|windsurf|vscodium|zed|jetbrains|idea64|pycharm|webstorm",
    )
});
static MESSENGERS: Lazy<Regex> = Lazy::new(|| {
    compile(r"(?i)mobilesms|whatsapp|telegram|signal|slack|discord|teams|messenger|wechat|xinwechat|line\b|kakao|viber|skype|zoom|lark|feishu|dingtalk")
});
static MAIL: Lazy<Regex> = Lazy::new(|| compile(r"(?i)apple\.mail|outlook|thunderbird|spark|airmail|olk(?:\.exe)?$"));
static FILES: Lazy<Regex> = Lazy::new(|| compile(r"(?i)apple\.finder|^explorer(?:\.exe)?$"));
static EDITING: Lazy<Regex> = Lazy::new(|| {
    compile(r"(?i)^(?:shift\+)?(?:tab|escape|left|right|up|down|home|end|pageup|pagedown|backspace|[a-z0-9,./=\[\]-])$")
});
static COMMANDS: Lazy<Regex> = Lazy::new(|| {
    compile(
        r"(?i)^(?:primary|ctrl|alt|shift)(?:\+(?:primary|ctrl|alt|shift))?\+(?:tab|left|right|up|down|home|end|pageup|pagedown|[a-z0-9,./=\[\]-])$",
    )
});
static DELETE_KEY: Lazy<Regex> = Lazy::new(|| compile(r"(?i)(?:^|\+)(?:delete|backspace)$"));
static PASTE: Lazy<Regex> = Lazy::new(|| compile(r"(?i)^(?:primary|ctrl)\+(?:shift\+)?v$"));

/// 판정 전에 이름을 접는다 — 전각 ASCII(`ＤＥＬＥＴＥ`)를 ASCII 로, 전각·줄바꿈 없는 공백을 공백 한 칸으로.
/// 의존성 없이 할 수 있는 만큼만이다: 키릴·그리스 등 모양이 같은 **유사 문자**는 접지 못한다(문서에 한계로 적는다).
pub fn fold_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut space = false;
    for c in name.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            0x3000 | 0x00A0 => ' ',
            _ => c,
        };
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out.trim().to_string()
}

/// 이 앱의 컨트롤 이름은 **웹 페이지·확장이 정한다** — 브라우저·Electron 계열.
/// 이런 앱에서는 "읽힌 일반 버튼 정중앙 클릭은 카드 생략"(`review::click_is_safe`)을 쓰지 않는다.
/// 목록은 알려진 앱의 휴리스틱이라 완전하지 않다(모르는 Electron 앱은 놓친다).
pub fn names_come_from_content(app_id: &str) -> bool {
    WEB_CONTENT.is_match(app_id)
}

static WEB_CONTENT: Lazy<Regex> = Lazy::new(|| {
    compile(
        r"(?i)^(?:chrome|msedge|firefox|brave|opera|vivaldi|iexplore|arc|thorium|chromium|msedgewebview2|electron|code|code - insiders|vscodium|cursor|windsurf|slack|discord|teams|ms-teams|whatsapp|signal|notion|obsidian|figma|postman|spotify|zoom|kakaotalk|line|whale|olk)(?:\.exe)?$",
    )
});

/// 컨트롤 이름이 무엇을 일으키는가. `harmless` 에 맞으면 `None`. 이름은 접어서(`fold_name`) 판정한다.
///
/// `harmless` 는 이름의 **앞부분**만 보는 규칙이다(`orders`·`shared`·`move up` 은 끝 고정이 없다). 앞부분이 맞아도
/// **그 뒤에 위험한 단어가 이어지면**(`Shared drive — Delete permanently`) 위험으로 판정한다 — 원본(opensky `cost.js`)은
/// 앞부분이 맞으면 통째로 넘기지만, 여기서는 더 묻는 쪽으로만 다르다.
pub fn named(name: &str) -> Option<Kind> {
    let folded = fold_name(name);
    let name = folded.as_str();
    if name.is_empty() {
        return None;
    }
    match HARMLESS.find(name) {
        Some(prefix) => risky_word(&name[prefix.end()..]),
        None => risky_word(name),
    }
}

/// 이름(또는 그 일부)에 결제·삭제·전송·이동·동의 단어가 있는가.
fn risky_word(name: &str) -> Option<Kind> {
    [
        (Kind::Pay, &*NAME_PAY),
        (Kind::Delete, &*NAME_DELETE),
        (Kind::Send, &*NAME_SEND),
        (Kind::Move, &*NAME_MOVE),
        (Kind::Agree, &*NAME_AGREE),
    ]
    .into_iter()
    .find(|(_, pattern)| pattern.is_match(name))
    .map(|(kind, _)| kind)
}

/// Enter·Space·줄바꿈이 무엇을 누르는가.
fn submits(declared: Declared, app_id: Option<&str>) -> Option<Kind> {
    let Some(app) = app_id else { return Some(Kind::Unknown) };
    if TERMINALS.is_match(app) {
        Some(Kind::Run)
    } else if MESSENGERS.is_match(app) {
        Some(Kind::Send)
    } else if declared == Declared::None {
        None
    } else {
        Some(Kind::Unknown)
    }
}

/// 조합키(정규화됨)가 무엇을 일으키는가.
fn key(chord: &str, declared: Declared, app_id: Option<&str>) -> Option<Kind> {
    if chord == "enter" || chord == "space" {
        return submits(declared, app_id);
    }
    if chord == "shift+enter" {
        return None;
    }
    if chord.ends_with("+enter") {
        return Some(Kind::Send);
    }
    if DELETE_KEY.is_match(chord) {
        if chord == "backspace" {
            return None;
        }
        // Windows 에서 Delete 는 파일 관리자에서만 삭제다.
        if chord == "delete" && app_id.is_some_and(|app| !FILES.is_match(app)) {
            return None;
        }
        return Some(Kind::Delete);
    }
    if app_id.is_some_and(|app| MAIL.is_match(app)) && chord == "primary+shift+d" {
        return Some(Kind::Send);
    }
    if chord == "primary+alt+v" {
        return Some(Kind::Move);
    }
    if app_id.map_or(true, |app| TERMINALS.is_match(app)) && PASTE.is_match(chord) {
        return Some(if app_id.is_some() { Kind::Run } else { Kind::Unknown });
    }
    if EDITING.is_match(chord) || COMMANDS.is_match(chord) {
        return None;
    }
    Some(Kind::Unknown)
}

/// 단계의 위험 종류. 없으면 `None`. 여러 개면 우선순위가 높은 것 하나.
pub fn classify(step: &Step, facts: &Facts) -> Option<Kind> {
    let mut found: Vec<Kind> = Vec::new();
    match step.declared {
        Declared::None => {}
        Declared::Pay => found.push(Kind::Pay),
        Declared::Delete => found.push(Kind::Delete),
        Declared::Run => found.push(Kind::Run),
        Declared::Send => found.push(Kind::Send),
        Declared::Move => found.push(Kind::Move),
        Declared::Agree => found.push(Kind::Agree),
    }
    match step.action {
        Action::Click | Action::DoubleClick => match facts.control_name {
            Some(name) => found.extend(named(name)),
            None if step.declared != Declared::None => found.push(Kind::Unknown),
            None => {}
        },
        Action::Press => found.extend(key(step.text.as_deref().unwrap_or(""), step.declared, facts.app_id)),
        Action::Type if step.text.as_deref().is_some_and(|t| t.contains('\r') || t.contains('\n')) => {
            found.extend(submits(step.declared, facts.app_id));
        }
        _ => {}
    }
    found.into_iter().min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(action: Action, text: Option<&str>, declared: Declared) -> Step {
        Step { action, at: None, text: text.map(str::to_string), dy: None, seconds: None, size: None, declared }
    }

    fn press(chord: &str, app: Option<&str>, declared: Declared) -> Option<Kind> {
        classify(&step(Action::Press, Some(chord), declared), &Facts { control_name: None, app_id: app })
    }

    fn click(name: Option<&str>, declared: Declared) -> Option<Kind> {
        classify(&step(Action::Click, None, declared), &Facts { control_name: name, app_id: None })
    }

    #[test]
    fn more_terminals_are_recognised_for_the_run_label() {
        for exe in ["powershell_ise.exe", "ConEmu64.exe", "Cmder.exe", "ubuntu.exe", "ubuntu2204.exe", "debian.exe", "WindowsTerminal.exe"] {
            assert_eq!(press("enter", Some(exe), Declared::None), Some(Kind::Run), "{exe}");
        }
        // 비슷한 이름의 일반 앱은 그대로(터미널로 보지 않는다).
        assert_eq!(press("enter", Some("notepad.exe"), Declared::None), None);
        assert_eq!(press("enter", Some("kalimba.exe"), Declared::None), None);
    }

    #[test]
    fn folding_catches_fullwidth_and_odd_spaces() {
        assert_eq!(named("ＤＥＬＥＴＥ"), Some(Kind::Delete), "전각 ASCII");
        assert_eq!(named("Ｐａｙ　ｎｏｗ"), Some(Kind::Pay), "전각 공백");
        assert_eq!(named("Place\u{00A0}your\u{00A0}order"), Some(Kind::Pay), "줄바꿈 없는 공백");
        assert_eq!(named("Place   your \t order"), Some(Kind::Pay), "공백 여러 칸");
        assert_eq!(fold_name("  Ｓａｖｅ  "), "Save");
        // 정상 이름은 그대로.
        assert_eq!(named("Save"), None);
        assert_eq!(named("저장"), None);
        assert_eq!(fold_name("5"), "5");
    }

    #[test]
    fn browser_and_electron_names_come_from_content() {
        for exe in ["chrome.exe", "msedge.exe", "Code.exe", "slack.exe", "Discord", "firefox.exe"] {
            assert!(names_come_from_content(exe), "{exe}");
        }
        for exe in ["CalculatorApp.exe", "notepad.exe", "explorer.exe", "devenv.exe", "UIA TEST FORM.exe"] {
            assert!(!names_come_from_content(exe), "{exe}");
        }
    }

    #[test]
    fn bookmarks_is_not_book() {
        assert_eq!(named("Bookmarks"), None);
    }

    #[test]
    fn book_now_is_pay() {
        assert_eq!(named("Book now"), Some(Kind::Pay));
        assert_eq!(named("Book"), Some(Kind::Pay));
        assert_eq!(named("Order now"), Some(Kind::Pay));
    }

    #[test]
    fn orders_tab_is_harmless() {
        assert_eq!(named("Orders"), None);
        assert_eq!(named("Order history"), None);
        assert_eq!(named("Payments"), None);
        assert_eq!(named("Posts"), None);
        assert_eq!(named("Shared"), None);
        assert_eq!(named("Move up"), None);
        assert_eq!(named("Order by price"), None);
    }

    #[test]
    fn a_harmless_prefix_does_not_hide_a_risky_word_after_it() {
        assert_eq!(named("Shared drive — Delete permanently"), Some(Kind::Delete));
        assert_eq!(named("Orders: Pay now"), Some(Kind::Pay));
        assert_eq!(named("Move up and send to everyone"), Some(Kind::Send));
        assert_eq!(named("Order history — Delete all"), Some(Kind::Delete));
    }

    #[test]
    fn korean_payment_is_pay() {
        assert_eq!(named("결제하기"), Some(Kind::Pay));
        assert_eq!(named("주문 내역"), Some(Kind::Pay), "opensky 와 같이 묻는 쪽으로 틀린다");
    }

    #[test]
    fn more_korean_buttons_are_asked_about() {
        for (kind, names) in [
            (Kind::Pay, &["이체", "송금하기", "출금", "구독", "예약하기", "기부하기", "구독 취소"][..]),
            (Kind::Delete, &["저장 안 함", "저장 안함", "저장하지 않음", "저장하지 않고 닫기", "초기화", "디스크 포맷"]),
            (Kind::Send, &["초대", "초대하기"]),
            (Kind::Move, &["바꾸기", "모두 바꾸기", "이름 바꾸기", "덮어쓰기"]),
            (Kind::Agree, &["동의", "동의하고 계속", "서명", "배포", "병합"]),
        ] {
            for name in names {
                assert_eq!(named(name), Some(kind), "{name}");
            }
        }
        assert_eq!(named("예약 내역 삭제"), Some(Kind::Delete), "해가 없는 앞부분이 뒤의 위험 단어를 가리지 않는다");
    }

    #[test]
    fn ordinary_korean_buttons_are_not_asked_about() {
        for name in [
            "확인", "취소", "닫기", "다음", "이전", "저장", "다른 이름으로 저장", "열기", "검색", "새로 고침", "설정", "도움말", "여기부터 시작",
            "거기부터 읽기", "지출금액", "출금액", "구독자", "예약 내역", "이체 내역", "구독 목록", "복사", "붙여넣기", "실행 취소",
        ] {
            assert_eq!(named(name), None, "{name}");
        }
    }

    #[test]
    fn more_apps_show_web_content() {
        for exe in ["whale.exe", "olk.exe"] {
            assert!(names_come_from_content(exe), "{exe}");
        }
    }

    #[test]
    fn korean_delete_is_delete() {
        assert_eq!(named("삭제"), Some(Kind::Delete));
        assert_eq!(named("휴지통 비우기"), Some(Kind::Delete));
    }

    #[test]
    fn german_loeschen_is_delete() {
        assert_eq!(named("Löschen"), Some(Kind::Delete));
        assert_eq!(named("Konto löschen"), Some(Kind::Delete));
    }

    #[test]
    fn word_boundaries_stop_substring_false_positives() {
        assert_eq!(named("Postcode"), None);
        assert_eq!(named("Preview"), None);
        assert_eq!(named("Remove"), Some(Kind::Delete));
        assert_eq!(named("Sign in"), None);
        assert_eq!(named("Sign"), Some(Kind::Agree));
        assert_eq!(named("Place your order"), Some(Kind::Pay));
        assert_eq!(named("Don’t save"), Some(Kind::Delete));
        assert_eq!(named("Share"), Some(Kind::Send));
        assert_eq!(named("Rename"), Some(Kind::Move));
        assert_eq!(named("Install"), Some(Kind::Agree));
        assert_eq!(named("Cancel"), None);
        assert_eq!(named(""), None);
    }

    #[test]
    fn enter_in_terminal_is_run() {
        assert_eq!(press("enter", Some("WindowsTerminal.exe"), Declared::None), Some(Kind::Run));
    }

    #[test]
    fn enter_in_slack_is_send() {
        assert_eq!(press("enter", Some("slack.exe"), Declared::None), Some(Kind::Send));
    }

    #[test]
    fn enter_unknown_app_is_unknown() {
        assert_eq!(press("enter", None, Declared::None), Some(Kind::Unknown));
    }

    #[test]
    fn enter_in_notepad_declared_none_is_none() {
        assert_eq!(press("enter", Some("notepad.exe"), Declared::None), None);
        // 모델이 무언가를 선언했으면 로컬이 모르는 앱에서는 Unknown 으로 묻는다.
        assert_eq!(press("enter", Some("notepad.exe"), Declared::Send), Some(Kind::Send));
    }

    #[test]
    fn ctrl_enter_is_send() {
        assert_eq!(press("primary+enter", Some("notepad.exe"), Declared::None), Some(Kind::Send));
        assert_eq!(press("shift+enter", Some("notepad.exe"), Declared::None), None);
    }

    #[test]
    fn delete_outside_explorer_is_none() {
        assert_eq!(press("delete", Some("notepad.exe"), Declared::None), None);
        assert_eq!(press("backspace", Some("explorer.exe"), Declared::None), None);
    }

    #[test]
    fn delete_in_explorer_is_delete() {
        assert_eq!(press("delete", Some("explorer.exe"), Declared::None), Some(Kind::Delete));
        assert_eq!(press("delete", None, Declared::None), Some(Kind::Delete));
    }

    #[test]
    fn shift_delete_is_delete() {
        assert_eq!(press("shift+delete", Some("notepad.exe"), Declared::None), Some(Kind::Delete));
    }

    #[test]
    fn paste_in_terminal_is_run() {
        assert_eq!(press("primary+v", Some("pwsh.exe"), Declared::None), Some(Kind::Run));
        assert_eq!(press("ctrl+shift+v", Some("WindowsTerminal.exe"), Declared::None), Some(Kind::Run));
    }

    #[test]
    fn paste_unknown_app_is_unknown() {
        assert_eq!(press("ctrl+v", None, Declared::None), Some(Kind::Unknown));
        // 알려진 비터미널 앱에서의 붙여넣기는 평범한 편집 단축키다.
        assert_eq!(press("ctrl+v", Some("notepad.exe"), Declared::None), None);
    }

    #[test]
    fn type_with_newline_in_terminal_is_run() {
        let s = step(Action::Type, Some("ls\n"), Declared::None);
        assert_eq!(classify(&s, &Facts { control_name: None, app_id: Some("cmd.exe") }), Some(Kind::Run));
        let plain = step(Action::Type, Some("ls"), Declared::None);
        assert_eq!(classify(&plain, &Facts { control_name: None, app_id: Some("cmd.exe") }), None);
    }

    #[test]
    fn model_can_raise_but_not_lower() {
        assert_eq!(press("tab", Some("notepad.exe"), Declared::Delete), Some(Kind::Delete));
    }

    #[test]
    fn model_none_cannot_hide_local_delete() {
        assert_eq!(press("delete", Some("explorer.exe"), Declared::None), Some(Kind::Delete));
    }

    #[test]
    fn severity_order_pay_over_send() {
        assert_eq!(click(Some("Pay"), Declared::Send), Some(Kind::Pay));
        assert_eq!(click(Some("Delete"), Declared::Pay), Some(Kind::Pay));
        assert_eq!(Kind::Pay < Kind::Delete && Kind::Delete < Kind::Run && Kind::Run < Kind::Send, true);
        assert!(Kind::Agree < Kind::Unknown);
    }

    #[test]
    fn click_without_name_declared_none_is_none() {
        assert_eq!(click(None, Declared::None), None);
    }

    #[test]
    fn click_without_name_declared_send_is_send() {
        assert_eq!(click(None, Declared::Send), Some(Kind::Send));
    }

    #[test]
    fn click_with_unmatched_name_is_none() {
        assert_eq!(click(Some("Cancel"), Declared::None), None);
    }

    #[test]
    fn right_click_never_uses_the_control_name() {
        let s = step(Action::RightClick, None, Declared::None);
        assert_eq!(classify(&s, &Facts { control_name: Some("Delete"), app_id: None }), None);
    }

    #[test]
    fn plain_editing_and_command_keys_are_none() {
        for chord in ["tab", "escape", "primary+a", "ctrl+z", "shift+tab", "alt+tab", "left"] {
            assert_eq!(press(chord, Some("notepad.exe"), Declared::None), None, "{chord}");
        }
        assert_eq!(press("meta+e", Some("notepad.exe"), Declared::None), Some(Kind::Unknown));
        assert_eq!(press("primary+alt+v", Some("notepad.exe"), Declared::None), Some(Kind::Move));
        assert_eq!(press("primary+shift+d", Some("outlook.exe"), Declared::None), Some(Kind::Send));
    }
}
