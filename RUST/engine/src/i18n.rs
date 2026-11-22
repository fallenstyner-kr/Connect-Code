//! i18n — 원본 `src/i18n` 의 핵심.
//!
//! `localize` 는 알려진 문구를 호스트 언어로 번역하고, 모르는 문장은 **원문 그대로**
//! 돌려준다(원본 `localizeRuntimeMessage` 과 같은 규칙 — 사본이 조용히 깨지지 않게).

use crate::config::Language;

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
    let lang = std::env::var("CONNECT_UI_LANG")
        .ok()
        .and_then(|l| l.parse::<Language>().ok())
        .unwrap_or(Language::En);
    translate(message, lang)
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
        ) => "모델이 지정되어 있지 않습니다. 설정 › Provider에서 모델 이름을 확인하세요".into(),
        (
            "connection failed",
            Language::Ko,
        ) => "엔드포인트에 연결하지 못했습니다. 주소와 API 키를 확인하세요".into(),
        // 원본 `main.ts:163` 은 이 문구를 ko 로 하드코딩한다 (사전 키 아님) — 여기선 원문 키로 둔다.
        (
            "no prompt to send — give one as an argument, or pipe it into `run -`",
            Language::Ko,
        ) => "보낼 내용이 없습니다. 실행할 프롬프트를 적어 주세요: connect-code-cli run \"<질문>\"".into(),
        ("Allow for this run", Language::Ko) => "이번 실행 동안 허용".into(),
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
        assert_eq!(translate("Allow for this run", Language::Ko), "이번 실행 동안 허용");
        assert_eq!(translate("Allow for this run", Language::En), "Allow for this run");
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
    fn resolve_auto() {
        assert_eq!(resolve_language(Language::Auto, "ko-KR"), Language::Ko);
        assert_eq!(resolve_language(Language::Auto, "en-US"), Language::En);
        assert_eq!(resolve_language(Language::Ko, "en-US"), Language::Ko);
    }
}
