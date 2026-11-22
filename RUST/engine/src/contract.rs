//! 계약 표 단일 모듈 — 원본 `plan/정리.md` Phase 0-3 · `vsix_plan/06-계약표.md`.
//!
//! 웹뷰 ↔ 호스트 ↔ 엔진이 주고받는 이름(플래그 · 환경변수 · 이벤트 · 메시지)을
//! 한 곳에 박는다. 세 호스트가 이 표를 기준으로 시험한다 (구현 원칙 3).
//! 이름 목록의 출처는 전부 실측이며, 기계가 대조하는 원본은 `.ref/surface.json` 이다
//! (그 파일 자기 주석: "C# 쪽이 인자를 더하거나 뺄 때 이 파일을 함께 고쳐야 한다.
//! 고치지 않으면 시험이 잡는다" — 그 시험이 `engine/tests/contract_surface.rs` 다).
//!
//! 여기 있는 것은 **이름뿐**이다. 생성 함수는 `webview_protocol.rs` 에 그대로 두고,
//! 이 모듈은 그 이름들의 정본 표다 (번역 계층을 두껍게 만들지 않는다 — W-2-2).

/// 원본 VS2022 가 엔진에 넘기는 플래그 18종 — `.ref/surface.json` 실측.
/// 순서도 그 파일 그대로다 (대조 시험이 순서까지 본다).
pub const CLI_FLAGS: [&str; 18] = [
    "engine",
    "base-url",
    "model",
    "think",
    "permission-mode",
    "output-language",
    "mode",
    "output-format",
    "prompt-file",
    "session",
    "queue-control-file",
    "interactive-control",
    "yes",
    "cwd",
    "memory-log-disabled",
    "config",
    "asset-base",
    "host-language",
];

/// 엔진이 읽는 환경변수 2종 — `.ref/surface.json` 실측.
/// `CONNECT_CODE_API_KEY`: EnvSecretStore 가 읽는 유일한 통로, 자식 프로세스에만 준다 (Plan 136 D-2).
/// `NO_COLOR`: (고정) 1 — ANSI 이스케이프가 JSON 줄에 섞이지 않게.
pub const ENV_VARS: [&str; 2] = ["CONNECT_CODE_API_KEY", "NO_COLOR"];

/// 원본 `RuntimeEvent` union 29종 — `src/engine/runtime/MessageTypes.ts` L123-162 실측.
/// (계획서 원문은 "24종" 이었고 06-계약표 에서 정정했다.)
///
/// 필드 규약 중 코드가 파싱하는 것 (원본 주석 실측):
/// - `tool-error`: `policyDenied` 표식 (`user-denied` / `no-response` / `mode:…` / `tool-access:…`),
///   `softBlock` (실패 예산을 쓰지 않은 쓰기 신선도 거절 — 오케스트레이터는 이를 세지 않는다).
/// - `permission-result`: `toolCallId`, `decisionSource` (`user` / `stored-rule` / `auto-policy`,
///   출처 없으면 `auto-policy` — 거짓 사용자 결정 금지).
/// - `retry`: `maxAttempts` (재시도 분모, 선택).
/// - `status`: `boundary: "steering-injected"` (끼어든 말을 대화에 넣은 순간).
/// - `contextWindow`: `maxTokens` 는 압축 판단과 같은 창 (`resolveWindow`), `windowSource`,
///   `windowState: "unknown"` 은 설정 상한을 쓴 경우.
pub const RUNTIME_EVENTS: [&str; 29] = [
    "text-delta",
    "reasoning-delta",
    "message-stop",
    "usage",
    "tool-call",
    "tool-result",
    "tool-error",
    "permission-request",
    "permission-result",
    "user-question",
    "user-answer",
    "retry",
    "error",
    "status",
    "session",
    "progress",
    "recovery",
    "contextWindow",
    "promptDelivery",
    "failure",
    "taskState",
    "agentStatus",
    "laneEvent",
    "userMessage",
    "goal",
    "plan",
    "multi-edit",
    "undo",
    "workflow-update",
];

/// union 이름 → 웹뷰로 나가는 이름이 다른 것 (실측).
/// 원본 union 은 `workflow-update` 이고, Rust 는 `make_workflow` 로 `"workflow"` 를 낸다
/// (`webview_protocol.rs` L302 실측) — 화면은 `case "workflow"` 로 받는다 (main.js 실측).
pub const RUNTIME_EVENT_RENAMED: [(&str, &str); 1] = [("workflow-update", "workflow")];

/// union 에 있으나 웹뷰에 아무것도 내지 않는 것 — 원본과 같이 (실측:
/// `webview.rs::event` 의 `"message-stop" => {}`, 코멘트 "원본과 같이 아무것도 안 낸다").
pub const RUNTIME_EVENT_SILENT: [&str; 1] = ["message-stop"];

/// 웹뷰 → 호스트 19종 (`main.js` 가 실제로 보내는 것) — plan/정리.md §2.1.
/// 인라인 재구현이 지어낸 4종 (`attach` · `attachment` · `settings:get` · `settings:export`) 은
/// 폐기 — 원본 계약 (`promptWithFile` · `openSettings` · `exportSettings`) 이 정본이다.
pub const WEBVIEW_TO_HOST: [&str; 19] = [
    "ready",
    "prompt",
    "promptWithFile",
    "queuePrompt",
    "stopGeneration",
    "permissionDecision",
    "userQuestionDecision",
    "modeSelected",
    "modelSelected",
    "setThinkMode",
    "newChat",
    "exportChat",
    "loadSession",
    "requestSessionList",
    "regenerate",
    "continuationResume",
    "getModels",
    "pickEngine",
    "manageSkills",
];

/// 호스트 → 웹뷰 — plan/정리.md §3.1 이 "빠진 것" 으로 등재한 19종.
/// (2026-11-18 실측: `RUST/webview/main.js` 가 이 19종을 **이미 처리한다** — 표의
/// "현재 31종 처리 + 빠진 19종" 은 원본 자산 전환 후 정정 필요, 07-체크리스트 반영.)
/// 생성 함수는 `webview_protocol.rs::make_*` 에 있고 (50개 실측) 대조 시험은 main.js 기준.
/// 06-계약표 §4 의 "빠진 것 19종" 은 **2026-11-18 실측으로 전부 처리 중** — 07-체크리스트 반영.
/// VS2022 호스트가 **추가로** 처리하는 것 9종 — plan/정리.md §2.2 실측
/// (공용 19종 + 이 9종 + 아래 옛 화면용 7종 = "웹뷰 메시지 35종").
pub const VS2022_HOST_ONLY: [&str; 9] = [
    "openSettings",
    "exportSettings",
    "importSettings",
    "pickMode",
    "pickModel",
    "pickProfile",
    "selectSecondBrainFolder",
    "continueRun",
    "submitPrompt",
];

/// VS2022 옛 화면(`Assets/chat.html`, ID 8개) 전용 7종 — plan/정리.md §2.2 실측.
/// 원본 자산 전환(plan/정리.md Phase 1) 후에도 살아 있는지 확인 필요 (미검증).
pub const VS2022_LEGACY_SCREEN: [&str; 7] = [
    "send",
    "stop",
    "permission",
    "question",
    "approvePermission",
    "answerQuestion",
    "cancelRun",
];

pub const HOST_TO_WEBVIEW: [&str; 19] = [
    "clearChat",
    "configNotice",
    "contextWindow",
    "goal",
    "injectPrompt",
    "laneEvent",
    "modeState",
    "multi-edit",
    "optionalUi",
    "outputVisibility",
    "permissionCanceled",
    "permissionDenied",
    "plan",
    "promptDelivery",
    "restoreMessages",
    "runtimeEvent",
    "sessionRestored",
    "streamReplace",
    "workflow",
];
