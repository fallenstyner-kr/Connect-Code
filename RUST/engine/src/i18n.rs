//! i18n — 원본 `src/i18n` 의 핵심.
//!
//! `localize` 는 알려진 문구를 호스트 언어로 번역하고, 모르는 문장은 **원문 그대로**
//! 돌려준다(원본 `localizeRuntimeMessage` 과 같은 규칙 — 사본이 조용히 깨지지 않게).

use crate::config::Language;
use std::sync::atomic::{AtomicU8, Ordering};

/// 프로세스 전역 UI 언어 (0 = 미설정 → `CONNECT_UI_LANG` 환경변수/영어, 1 = ko, 2 = en).
/// 호스트가 `language` 설정 · `--host-language` 를 해석한 뒤 `set_ui_language` 로 한 번 고정한다.
static UI_LANG: AtomicU8 = AtomicU8::new(0);

/// 설정값(`auto|ko|en`)과 호스트 로캘로 전역 UI 언어를 고정한다 (`auto` 해석은 `resolve_language`).
pub fn set_ui_language(setting: Language, host_locale: &str) -> Language {
    let lang = resolve_language(setting, host_locale);
    UI_LANG.store(if lang == Language::Ko { 1 } else { 2 }, Ordering::Relaxed);
    lang
}

/// 현재 UI 언어. 미설정이면 `CONNECT_UI_LANG`, 그것도 없으면 영어.
pub fn ui_language() -> Language {
    match UI_LANG.load(Ordering::Relaxed) {
        1 => Language::Ko,
        2 => Language::En,
        _ => std::env::var("CONNECT_UI_LANG")
            .ok()
            .and_then(|l| l.parse::<Language>().ok())
            .map(|l| if l == Language::Auto { Language::En } else { l })
            .unwrap_or(Language::En),
    }
}

/// 두 언어 문구 중 현재 UI 언어에 맞는 쪽을 고른다 (사전 키가 없는 동적 문구용).
pub fn tr(ko: &str, en: &str) -> String {
    pick(ui_language(), ko, en)
}

/// 사용자가 멈춘 도구 호출의 결과 문구.
pub fn stopped_by_user() -> String {
    tr("사용자가 실행을 중지했습니다.", "You stopped the run.")
}

/// `tr` 의 순수 형태 — 전역 상태 없이 언어를 직접 받는다.
pub fn pick(lang: Language, ko: &str, en: &str) -> String {
    if lang == Language::Ko { ko.to_string() } else { en.to_string() }
}

/// `auto` 해석 — 원본 `resolveLanguageSetting`.
pub fn resolve_language(setting: Language, host_locale: &str) -> Language {
    if setting != Language::Auto {
        return setting;
    }
    if host_locale.to_lowercase().starts_with("ko") {
        Language::Ko
    } else {
        Language::En
    }
}

/// 문구 번역. 모르는 문장은 원문 그대로.
pub fn localize(message: &str) -> String {
    translate(message, ui_language())
}

pub fn translate(message: &str, lang: Language) -> String {
    // 원본 `runtimeMessages.ts:565` — 정규식 키. 커맨드 이름이 안에 들어가므로 정확한 문자열
    // 매치로는 만들 수 없다 (원본 사본 규약대로 여기만 분기).
    if lang == Language::Ko {
        if let Some(rest) = message.strip_prefix("Unknown command: ") {
            return format!("알 수 없는 명령입니다: {rest}");
        }
    }
    // 원본 `runtimeMessages.ts:565` — 커맨드 이름이 키 안에 들어가는 정규식 키
    // (`/^Unknown command: ([\s\S]+)$/` → ko "알 수 없는 명령입니다: $1"). 정확한 문자열
    // 매치로는 만들 수 없으니 이 키만 분기로 받는다 (원본 사본 규약).
    if lang == Language::Ko {
        if let Some(rest) = message.strip_prefix("Unknown command: ") {
            return format!("알 수 없는 명령입니다: {rest}");
        }
    }
    match (message, lang) {
        ("fetch failed", Language::Ko) => "모델 서버와 통신하지 못해 실행이 멈췄습니다".into(),
        (
            "no model configured",
            Language::Ko,
        ) => "모델이 지정되어 있지 않습니다. 설정 › 일반 · 연결 · 프로필에서 모델 이름을 확인하세요".into(),
        (
            "connection failed",
            Language::Ko,
        ) => "엔드포인트에 연결하지 못했습니다. 주소와 API 키를 확인하세요".into(),
        // 원본 `main.ts:163` 은 이 문구를 ko 로 하드코딩한다 (사전 키 아님) — 여기선 원문 키로 둔다.
        (
            "no prompt to send — give one as an argument, or pipe it into `run -`",
            Language::Ko,
        ) => "보낼 내용이 없습니다. 실행할 프롬프트를 적어 주세요: connect-code-cli run \"<질문>\"".into(),
        ("Allow everything for this run", Language::Ko) => "이번 실행 동안 모두 허용".into(),
        _ => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown() {
        assert_eq!(translate("fetch failed", Language::Ko), "모델 서버와 통신하지 못해 실행이 멈췄습니다");
        assert_eq!(translate("something else", Language::Ko), "something else");
        assert_eq!(translate("fetch failed", Language::En), "fetch failed");
        assert_eq!(translate("Allow everything for this run", Language::Ko), "이번 실행 동안 모두 허용");
        assert_eq!(translate("Allow everything for this run", Language::En), "Allow everything for this run");
        // 원본 main.ts:163 의 빈 프롬프트 거절 (BUG-040 — help 가 광고한 exit 2 경로).
        assert_eq!(
            translate(
                "no prompt to send — give one as an argument, or pipe it into `run -`",
                Language::Ko
            ),
            "보낼 내용이 없습니다. 실행할 프롬프트를 적어 주세요: connect-code-cli run \"<질문>\""
        );
    }

    #[test]
    fn unknown_command_is_a_regex_key() {
        // 원본 runtimeMessages.ts:565 — 커맨드 이름이 키 안에 들어가는 정규식 키.
        assert_eq!(
            translate("Unknown command: foo", Language::Ko),
            "알 수 없는 명령입니다: foo"
        );
        assert_eq!(translate("Unknown command: foo", Language::En), "Unknown command: foo");
    }

    #[test]
    fn pick_follows_language() {
        assert_eq!(pick(Language::Ko, "가", "a"), "가");
        assert_eq!(pick(Language::En, "가", "a"), "a");
        // auto 는 resolve_language 를 거친 뒤에만 의미가 있다 — 그대로 오면 영어로 본다.
        assert_eq!(pick(Language::Auto, "가", "a"), "a");
    }

    #[test]
    fn resolve_auto() {
        assert_eq!(resolve_language(Language::Auto, "ko-KR"), Language::Ko);
        assert_eq!(resolve_language(Language::Auto, "en-US"), Language::En);
        assert_eq!(resolve_language(Language::Ko, "en-US"), Language::Ko);
    }
}
