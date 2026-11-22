//! 공용 타입 파일 — vsix_plan/06-계약표 §5 (A-5 파일 형식) 의 데이터 명세.
//!
//! 문서가 열거한 엔티티를 한 파일에서 import 가능하게 모은다. 정의는 원주 모듈에 두고
//! 여기서는 **재수출**만 한다 (번역 계층을 두껍게 만들지 않는다 — W-2-2).
//! 예외는 세션 파일 형식 하나 — 그 형식을 코드는 지금까지 `serde_json::Value` 로만 다뤘고
//! (session.rs `read_store`/`write_store`), 타입은 없었다. 아래 세 타입이 그 자리다
//! (keys 는 전부 코드 실측: `active`·`conversations`·`id`·`createdAt`·`updatedAt`·
//! `messages`·`reasoningEcho` / message `role`·`content` / echo `scope`·`toolCallId`·`text`).
//!
//! 여기 있는 것은 **선언뿐**이다 — session.rs 는 당장 이 타입을 쓰지 않는다 (그 코드 경로는
//! Value 그대로). 이 파일의 몫은 문서 명세의 타입을 한 곳에서 import 가능하게 하는 것.

use serde::{Deserialize, Serialize};

// ================================================================ 세션 파일 형식 (A-5)

/// 세션 파일 `{ "active": "<id>", "conversations": [...] }` — 원본 `SessionPaths.cs` 58,575 B 의 형식.
/// `active` 가 없거나 가리키는 대화가 없으면 마지막 대화가 활성이다 (session.rs 규약).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionStore {
    pub active: Option<String>,
    pub conversations: Vec<SessionConversation>,
}

/// 대화 한 개 — 코드 실측 키: id · createdAt · updatedAt · messages · reasoningEcho.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionConversation {
    pub id: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub messages: Vec<SessionMessage>,
    /// 저장된 추론 에코 — `reasoning_echo::EchoRecord` 가 메모리 쪽 정본이고,
    /// 여기서는 파일에 박히는 키 이름 (`toolCallId`) 으로만 적는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_echo: Option<Vec<SessionEcho>>,
}

/// 메시지 한 개 — 코드 실측 키: role · content.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionMessage {
    pub role: String,
    pub content: String,
}

/// 에코 한 개 — 파일에 박히는 키: scope · toolCallId · text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionEcho {
    pub scope: String,
    pub tool_call_id: String,
    pub text: String,
}

// ================================================================ 나머지 엔티티 (재수출)

pub use crate::args::CliArgs; // 프롬프트 파일 (A-5)
pub use crate::config::Settings; // 설정 파일 (A-5)
pub use crate::contract::{
    CLI_FLAGS, ENV_VARS, HOST_TO_WEBVIEW, RUNTIME_EVENTS, VS2022_HOST_ONLY, VS2022_LEGACY_SCREEN,
    WEBVIEW_TO_HOST,
}; // 플래그 18 · 환경변수 2 · 메시지 표 · RuntimeEvent 29종 (06-계약표 §1~§4)
pub use crate::p16_admission::{ControlResponse, QueuedPrompt}; // 조종 파일 (A-5) — 정의는 p16, control.rs 는 쓰는 쪽
pub use crate::goal::Goal; // 목표 (A-5)
pub use crate::p16_admission::InteractionAnswer; // 조종 파일 응답 (A-5)
pub use crate::plan::Plan; // 계획 (A-5)
pub use crate::trust::TrustStore; // 신뢰 (A-5)
pub use crate::undo::{Checkpoint, Mutation}; // 되돌리기 (A-5)

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_types_match_the_measured_wire_keys() {
        // 코드가 실제로 읽고 쓰는 그대로 (session.rs 실측 키). 타입이 명세와 1:1 이어야
        // 이 왕복이 걸린다 — 이게 이 파일의 시험이다.
        let store: SessionStore = serde_json::from_str(
            r#"{ "active": "a",
                 "conversations": [ {
                   "id": "a", "createdAt": "100", "updatedAt": "200",
                   "messages": [ { "role": "user", "content": "hi" } ],
                   "reasoningEcho": [ { "scope": "s", "toolCallId": "t", "text": "x" } ]
                 } ] }"#,
        )
        .expect("실측 형식을 파싱해야 한다");
        assert_eq!(store.active.as_deref(), Some("a"));
        let c = &store.conversations[0];
        assert_eq!(c.id, "a");
        assert_eq!(c.created_at.as_deref(), Some("100"));
        assert_eq!(c.messages[0].role, "user");
        assert_eq!(c.reasoning_echo.as_ref().unwrap()[0].tool_call_id, "t");

        // 거꾸로 — 코드가 쓰는 json! 모양으로 직렬화된다.
        let back = serde_json::to_value(&store).unwrap();
        assert!(back.get("active").is_some());
        assert!(back["conversations"][0].get("createdAt").is_some());
        assert!(back["conversations"][0]["reasoningEcho"][0]
            .get("toolCallId")
            .is_some());
        assert!(back["conversations"][0]["messages"][0].get("content").is_some());

        // 코드 실측: 빈 파일은 `{ "conversations": [] }` (active 없음) — 기본값과 같다.
        let empty: SessionStore = serde_json::from_str(r#"{ "conversations": [] }"#).unwrap();
        assert_eq!(empty, SessionStore::default());
    }

    // 재수출이 home 모듈의 실제 타입과 같다는 증거 — 이 라인들이 컴파일되는 것 자체가 시험이다
    // (여기 이름이 타입을 새로 만들었다면 반환형이 어긋나서 컴파일이 깨진다. 호출은 안 한다).
    #[test]
    fn reexports_are_the_same_types_as_their_home_modules() {
        let _: fn() -> Plan = || -> crate::plan::Plan { unreachable!() };
        let _: fn() -> Goal = || -> crate::goal::Goal { unreachable!() };
        let _: fn() -> Checkpoint = || -> crate::undo::Checkpoint { unreachable!() };
        let _: fn() -> Mutation = || -> crate::undo::Mutation { unreachable!() };
        let _: fn() -> TrustStore = || -> crate::trust::TrustStore { unreachable!() };
        let _: fn() -> Settings = || -> crate::config::Settings { unreachable!() };
        let _: fn() -> CliArgs = || -> crate::args::CliArgs { unreachable!() };
        // ControlResponse 는 p16_admission 에 있다 (control.rs 는 쓰는 쪽).
        let _: fn() -> ControlResponse = || -> crate::p16_admission::ControlResponse {
            unreachable!()
        };
        let _: fn() -> QueuedPrompt = || -> crate::p16_admission::QueuedPrompt { unreachable!() };
        let _: fn() -> InteractionAnswer = || -> crate::p16_admission::InteractionAnswer {
            unreachable!()
        };
    }
}
