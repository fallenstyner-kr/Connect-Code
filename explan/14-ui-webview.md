# Webview (src/ui/webview/)

이 문서는 사이드바 챗의 webview 프론트엔드(정적 HTML/CSS + 순수 JS + host↔webview 메시지 타입)를 다룹니다. Host 쪽(webview를 만들고 메시지를 중계하는 `SidebarChatProvider`)은 `explan/13-ui-core.md`를 참고하세요.

전체 그림: `WebviewHtml.ts`가 CSP nonce를 포함한 HTML 문자열을 만들고(`src/ui/webview/index.html`은 그 템플릿의 원본/미리보기용 정적 사본), 그 안에서 로드되는 `messaging.js`(postMessage 큐잉) → `formatter.js`(마크다운/코드 하이라이팅) → `main.js`(DOM 렌더링 + 이벤트 처리) 순서로 스크립트가 실행됩니다. host와 주고받는 메시지의 타입은 `types.ts`(`WebviewToHost`/`HostToWebview`)에 정의되어 있고, `main.js`는 이 계약을 그대로 구현합니다(런타임에는 타입 체크가 없으므로 `types.ts`가 유일한 명세입니다).

---

### `src/ui/webview/types.ts`

**역할**: host(`SidebarChatProvider`)와 webview(`main.js`) 사이의 `postMessage` 프로토콜 타입 정의. 이 파일이 사실상 두 쪽의 계약서다.

**주요 export**:
- `interface ProfileSummary { id; label; engine; model }` — 헤더에 표시할 활성 프로필 요약.
- `type WebviewPromptMode = "queue" | "inject" | "abort-redirect"` — 실행 중 새 프롬프트가 들어왔을 때의 처리 방식(대기열/스티어링 주입/중단 후 재지시).
- `interface AttachedFile { name; type; data }` — base64 데이터 URL 페이로드를 담는 첨부파일.
- `interface ToolUseView { id; name; input }` / `interface ToolResultView { ok; content; data? }` — 도구 호출/결과 카드 렌더링용 뷰 모델.
- `interface PermissionRequestView { requestId; reason; detail; critical?; toolUse }` — `critical`이 true면 webview 카드가 "Allow Always" 버튼을 숨긴다(치명적 승인은 기억되지 않음).
- `interface WebviewOutputVisibilitySettings { hideNonEssentialTasks; hideNonEssentialMessages; showHiddenSummary }` — 비필수 출력 숨김 설정.
- `interface WebviewOptionalUiSettings { voiceEnabled; vimModeEnabled; imagePasteEnabled }`
- `interface UserQuestionView { requestId; question; options?; status?; answer?; timeoutMs?; defaultAnswer? }` — `timeoutMs`/`defaultAnswer`는 카드에 카운트다운을 보여주기 위함(Plan 112).
- `interface SessionListItem { id; title; updatedAt; messageCount; active }` — 세션 피커 모달 목록 항목.
- `type WebviewToHost = ...` — webview → host 메시지 유니온. 대표: `ready`, `i18n:get`, `getModels`, `prompt`/`promptWithFile`/`queuePrompt`(mode 포함), `continuationResume`, `stopGeneration`, `regenerate`, `permissionDecision`, `userQuestionDecision`, `modeSelected`/`modelSelected`, `pickEngine`/`pickMode`/`pickModel`, `exportChat`/`newChat`, `requestSessionList`/`loadSession`, `openSettings`/`exportSettings`/`importSettings`, `manageSkills`, `selectSecondBrainFolder` 등.
- `type SlashViewResult = {kind:"text";text} | {kind:"error";message} | {kind:"json";value}`
- `PermissionRequestView.allowForRunLabel` — 있으면(VS2022, 비-critical) 카드에 이 글자로 버튼을 두고 `permissionDecision` 의 `allowForRun` 을 보낸다. VS Code 는 보내지 않아 카드가 그대로다. 글자는 기억 범위를 말한다: bash 는 이벤트의 `runScope`(`` `npm test` 종류``), 범위 없는 체인 명령은 버튼이 없다(`webviewRenderer.allowForRunButton`).
- `focusInput` — `restoreText`(입력칸으로 되돌림) · `notice`(글 없이 안내 한 줄, 실행 표시를 건드리지 않음, VS2022 호스트 안내). `PermissionRequestView.cannotRemember` — VS2022 카드에서 "항상 허용" 을 숨긴다(2026-11-04 QA 묶음 C).
- `type HostToWebview = ...` — host → webview 메시지 유니온. 대표: `i18n:update`, `modelsList`, `modeState`, `outputVisibility`/`optionalUi`, `restoreMessages`/`clearChat`/`focusInput`/`injectPrompt`, 스트리밍(`streamStart`/`streamChunk`/`streamReplace`/`finalAnswer`/`streamEnd`), `progress`/`usage`/`retry`/`recovery`/`contextWindow`/`promptDelivery`/`failure`/`taskState`/`agentStatus`, `goal`/`plan`/`multi-edit`/`workflow`/`laneEvent`/`userMessage`, `userQuestion`/`userQuestionCanceled`, `toolStart`/`toolEnd`, `permissionPreparing`/`permissionRequest`/`permissionResolved`/`permissionDenied`/`permissionCanceled`, `init`/`settingsChanged`/`configNotice`, `runtimeEvent`(레거시 경로), `slashResult`, `incompleteRun`, `sessionList`/`sessionRestored`, `queue`, `error`.
- `interface DisplayMessage { role; text?; content }` — 세션 복원 시 렌더링할 메시지 뷰 모델.

**로직 설명**: 순수 타입 파일이며 런타임 로직은 없다. `main.js`의 `ConnectMessaging.onMessage` switch문의 각 case가 `HostToWebview`의 각 variant와, `ConnectMessaging.post(type, payload)` 호출들이 `WebviewToHost`의 각 variant와 1:1 대응한다.

---

### `src/ui/webview/WebviewHtml.ts`

**역할**: webview에 실제로 주입되는 HTML 문자열을 조립. CSP(Content-Security-Policy) nonce를 생성하고 `index.html`과 (거의) 동일한 마크업을 TypeScript 템플릿 리터럴로 반환한다.

**주요 export**:
- `interface WebviewHtmlOptions { cspSource; styleUri; scriptUri?; messagingUri?; formatterUri?; mainUri?; nonce? }`
- `renderWebviewHtml(options: WebviewHtmlOptions): string` — `nonce`가 없으면 `createNonce()`로 생성. `mainUri`/`messagingUri`/`formatterUri`가 개별로 없으면 `scriptUri`(구버전 호환)나 `mainUri`로 폴백. CSP 메타 태그(`default-src 'none'; ... script-src ${cspSource} 'nonce-${nonce}'`)를 포함한 `<head>`와, 인라인 `<style>` 폴백(외부 CSS 로드 실패 시에도 welcome 카드가 보이도록 핵심 레이아웃만 복제)을 가진 `<body>`를 반환. 본문에는 topbar(모드/모델 select, 프로필/스킬/설정/내보내기/새채팅 버튼), status bar, chat 영역(welcome 카드 + `assistantPanel`), composer(첨부 미리보기, textarea, context gauge SVG, vim/voice/attach/stop/send 버튼)가 포함되고, 마지막에 `messagingUri` → `formatterUri` → `mainUri` 순으로 `<script nonce="...">` 태그 3개를 로드한다.
- `createNonce(): string` — 32자 랜덤 영숫자 문자열(CSP `script-src` nonce).

**로직 설명**: `SidebarChatProvider.renderHtml()`이 이 함수를 호출하며, 각 URI는 `webview.asWebviewUri(...)`로 변환된 실제 리소스 경로다. `index.html`은 이 함수가 만드는 HTML의 정적 참고본(플레이스홀더 `__CSP_SOURCE__`/`__NONCE__`/`__STYLE_URI__`/`__MESSAGING_URI__`/`__FORMATTER_URI__`/`__MAIN_URI__` 포함)으로, 실제 런타임에는 `renderWebviewHtml()`이 생성한 문자열이 쓰인다.

---

### `src/ui/webview/index.html`

**역할**: 코드 파일 아님 — HTML 템플릿. `WebviewHtml.ts`의 `renderWebviewHtml()`이 만드는 마크업과 동일한 구조를 가진 정적 사본으로, CSP source/nonce/스크립트 URI 자리에 `__CSP_SOURCE__`, `__NONCE__`, `__STYLE_URI__`, `__MESSAGING_URI__`, `__FORMATTER_URI__`, `__MAIN_URI__` 플레이스홀더가 그대로 남아 있다(치환 로직 없이 순수 참고/미리보기 용도로 보인다 — 실제 서빙 경로는 `WebviewHtml.ts`).

**구조**: `<head>`에 CSP `<meta>`와 `main.css` 링크. `<body class="is-empty">`에 topbar(브랜드, 모드/모델 select, 프로필/스킬/설정/내보내기/새채팅 아이콘 버튼) → `#statusBar` → `<main>`(welcome 카드가 있는 `#chat`, `#attachPreview` + composer textarea + context gauge SVG + vim/voice/attach/stop/send 버튼이 있는 `<footer class="composer">`) → 마지막에 `messaging.js`/`formatter.js`/`main.js` 3개 스크립트 태그. (Plan 130) `.composer-actions` 안 `#contextGauge` 바로 앞에 `#thinkModeControl`(`<label>` + native `<select id="thinkModeSelect">` OFF/ON/AUTO) 추가 — `WebviewHtml.ts`와 동일 위치/구조 유지.

---

### `src/ui/webview/main.css`

**역할**: 코드 파일 아님 — webview 전체 스타일시트(약 1260줄). CSS 커스텀 프로퍼티(`--bg`, `--panel`, `--accent` 등)로 다크 팔레트를 기본값으로 정의하고, `body.vscode-light`로 라이트 테마를 오버라이드한다.

**구조 개요**:
- **레이아웃 뼈대**: `html,body`/`.topbar`/`.main`/`.chat`/`.composer` — 상단바·중앙 스크롤 영역·하단 입력창의 flex 세로 배치.
- **툴바/버튼**: `.icon-button`, `.send-button`, `.profile-button`, `.mode-select`/`.model-select`, `.stop`(정지 버튼은 실행 중에만 `.is-visible`).
- **출력 시퀀스 카드들**: `.task-entry`(상태별 `completed`/`incomplete`/`paused`/`pending`/`failed`/`canceled` 좌측 보더 색), `.task-output`/`.assistant-output`/`.tool-output`/`.usage-output`/`.goal-output`/`.plan-output`/`.multi-edit-output`/`.lane-event-output`/`.user-message-output`/`.retry-output`/`.recovery-output`/`.error-output` 등 `main.js`가 만드는 각 이벤트 타입별 카드 스타일. `.assistant-inline-output.duplicate-response`는 반복 응답을 접어서(`max-height` 제한 + 클릭 시 `.expanded`) 표시.
- **plan/multi-edit 세부**: `.plan-phase-list`, `.plan-decision-gate`, `.plan-graph-trace`, `.multi-edit-task-table`/`.multi-edit-task-row`(상태별 색상).
- **질문/권한 카드**: `.question-output`/`.permission-output`(paused/completed/failed/canceled 상태별 배경), `.question-input-row`, `.question-countdown`, `.permission-detail`, `.permission-note`.
- **메시지 버블**: `.msg`, `.msg-head`, `.avatar`, `.msg-body`(user/error/config-notice 변형), 스트리밍 커서(`.stream-active::after`의 `caretBlink` 애니메이션).
- **코드 블록**: `.code-wrap`, `.code-lang`, `.copy-code`, 인라인 `code`/`a` 색상.
- **컴포저**: `.composer-box`, `textarea`, `.context-gauge`(SVG 도넛 — `.warn`/`.full` 상태 클래스로 색 전환), `.attach-preview`/`.attach-chip`. (Plan 130) `.think-mode-control`/`.think-mode-select`(compact pill select) — `.conditional`/`.unsupported`/`.blocked`/`.pending` 상태 클래스, 300px 이하 media query에서 `.think-mode-label` 숨김(select의 `aria-label`/현재 option text로 접근성 유지).
- **모달**: `.session-modal-backdrop`/`.session-modal`(세션 피커 "+"와 설정 "S" 버튼이 공유하는 오버레이 스타일), `.session-history-item`, `.session-item-badge`.
- **테마 오버라이드**: `body.vscode-light { --bg: #f3f3f3; ... }` 블록이 다크 팔레트 변수들을 밝은 값으로 재정의.
- **기타**: `.status-pill`(큐 상태 칩), `.status-bar.has-queue`(얇은 진행바를 큐 표시용으로 확장), keyframes `statusSweep`/`msgIn`/`caretBlink`.

---

### `src/ui/webview/main.js`

**역할**: 코드 파일 아님이 아니라 실제 JS — webview의 전체 DOM 렌더링/이벤트 로직(약 2300줄, IIFE 하나). `ConnectMessaging`/`ConnectFormatter`(다른 두 스크립트가 전역에 노출)에 의존하며, `HostToWebview` 메시지를 받아 채팅 UI를 그리고 `WebviewToHost` 메시지를 host로 보낸다.

**주요 함수 (발췌 — 전체가 하나의 클로저 안에 있어 export 없음)**:

- `t(key): string` / `applyI18n(bundle)` — i18n 문자열 조회 및 `data-i18n*` 속성이 붙은 DOM에 일괄 적용. (Plan 130) `data-i18n-aria-label` 처리 추가(`data-i18n-title`과 동일 패턴).
- `setSending(value: boolean): void` — 전송 중 UI 상태(정지 버튼 표시, placeholder 문구, 큐 모드 색) 토글. (Plan 130) 끝에 `renderThinkMode()`를 호출해 run 시작/종료 시 selector의 busy-guard도 함께 갱신.
- `renderThinkMode(state?)` — (Plan 130 신규) host의 authoritative `ThinkModeViewState`로 `#thinkModeSelect`를 그린다. `state` 생략 시 마지막 상태로 재렌더(예: `sending`만 바뀐 경우). `configuredMode`를 select 값으로, `availability`가 `unsupported`/`blocked`면 ON/AUTO `<option>`을 비활성화(OFF만 선택 가능), `sending || thinkModePending`이면 select 전체를 비활성화. `title`을 상태별 i18n 툴팁 키(`thinkMode.tooltip.{availability}`, busy면 `thinkMode.tooltip.busy`)로 갱신. 사용자가 select를 바꾸면 `thinkModePending=true` 설정 후 `setThinkMode` 메시지를 post하고, host가 `settingsChanged`로 authoritative 상태를 돌려줄 때만 `thinkModePending`이 해제된다(낙관적 값 표시 없음, 낙관적 잠금만).
- `resetOutputSequence()` / `resetAssistantPanel()` — 새 스트림 시작 전 모든 카드 참조 Map(`toolOutputEls`, `permissionEls`, `questionEls`, `laneEventEls`, `multiEditEls`, `workflowEls` 등)을 초기화.
- `ensureAssistantInline()` — 현재 응답 블록(`assistantOutputEl`)이 DOM 순서상 최신이 아니면(도구 카드가 그 뒤에 추가된 경우) 이전 응답을 확정(finalize)하고 새 응답 블록을 만든다.
- `addMessage(text, role): HTMLElement` — 유저/어시스턴트 메시지 버블을 `#chat`에 추가(`ConnectFormatter.formatMarkdown`으로 렌더링).
- `renderConfigNotice(changes: string[])` — 설정 변경 알림 카드를 **하나만** 유지하며 내용을 갱신(연속 변경이 카드 여러 개로 쌓이지 않도록).
- `startStream(options)` / `ensureOutputSequence()` — 새 `.msg` + `.output-sequence` 컨테이너 생성(이미 있으면 재사용).
- `appendTaskEntry(title, options)` / `appendTaskOutput(content, options)` — 출력 시퀀스에 카드/본문을 추가하는 공통 헬퍼. `options.key`로 같은 카드의 중복 추가를 막고, `shouldHideTask`/`shouldHideMessage`(출력 가시성 설정)로 비필수 카드를 건너뛰며 `recordHidden()`으로 개수만 집계.
- `isEssentialOutput(kind, status, level): boolean` — assistant/permission/question/error/failure/tool-call/bash/agent-status/goal/plan/**workflow/multi-edit/lane** kind이거나 failed/canceled/paused/denied/warning/blocked/incomplete 상태면 항상 표시.
  - **QA v57: `user-message`를 추가했다 — 보고된 증상의 정확한 원인.** 슬래시 결과는 `case "slashResult"`에서 `kind:"user-message"` + status `completed`로 그려지는데 둘 다 목록에 없었다. `autopilot:` 은 라우팅됐고 핸들러가 `kind:"text"`로 거부 사유를 돌려줬는데(이미 활성/일시정지 드라이브, `startExclusive` busy/reused 등) **그 문장이 통째로 지워졌다** — 카드 1 + 출력 1 = 보고된 "1 task(s), 1 message(s)". 이 kind를 쓰는 세 자리(입력 경고·엔진 알림·슬래시 결과)는 전부 사용자에게 직접 말하는 것이라 접기 대상이 아니다.
  - **QA v57: 작업 카드 셋을 추가했다.** autopilot·ralph·ultragoal은 `kind:"workflow"`, 오케스트레이션은 `multi-edit`, 스폰된 레인은 `lane`으로 그려지는데 셋 다 목록에 없어, 접기를 켜면 실행 전체가 `Hidden non-essential output: N task(s), M message(s).` 한 줄로 축약됐다(사용자 보고: `autopilot:` 을 걸었는데 그 줄만 나왔다). 상태 목록은 실패 계열뿐이라 **정상 진행은 숨고 실패만 보이는** 반대 동작이었다. `progress`·`retry`·`recovery`·`usage`·`task-state`는 계속 접힌다 — 하트비트 잡음을 줄이는 것이 이 기능의 목적이다.
  - **QA v57: 기본값이 설정과 갈라져 있었다.** 웹뷰 초기 `outputVisibility`가 `hideNonEssential*: true`였고 `configureOutputVisibility`도 값이 없거나 필드가 `undefined`면 `!== false`로 숨김을 켰다 — `schema.ts`의 기본값은 `false`다. 전달이 한 번 새면 사용자가 켠 적 없는 숨김이 걸리고, 그것은 "아무것도 실행되지 않았다"로 보인다. 둘 다 `false`로 맞췄다.
  - **QA v57: 숨겨진 카드의 갱신을 다시 세지 않는다.** `appendTaskEntry`의 숨김 분기가 키 등록 전에 `null`을 반환해 호출부가 카드를 캐시하지 못하고(`workflowEls.set`이 `if (entryEl)` 안에 있다) 스냅샷마다 같은 카드를 새 hidden으로 셌다. 전용 `hiddenTaskKeys` 집합으로 한 번만 센다 — 보이는 쪽의 `taskKeys`와 분리한 이유는 한 집합을 공유하면 숨김 중 등록된 키가 나중에 보이는 카드의 생성을 막기 때문이다. `resetOutputSequence()`가 함께 비운다.
- `appendAssistantOutput(delta)` / `replaceAssistantOutput(rawText, replacement)` / `setFinalAnswer(rawText)` — 스트리밍 텍스트 누적/치환/최종 확정. `formatAssistantResponse` → `maybeUnwrapJsonString`(JSON 문자열로 온 답을 언랩) → `stripReasoningTags`(`<think>` 제거) → `insertSentenceLineBreaks`(코드펜스 밖 문장에 줄바꿈 삽입) 파이프라인을 거친다.
  - **QA 2026-10-22 (V-BUG-001)**: `setFinalAnswer` 는 지금 열린 상자(또는 이 실행에서 오류로 먼저 닫힌 상자, `runFinalizedResponseEl`)의 글이 finalAnswer 와 같으면(`sameAnswer` — `formatAssistantResponse` 후 공백을 접어 비교) **그 상자를 쓴다.** 예전에는 답 뒤에 Usage/tokens 카드가 붙으면 `ensureAssistantInline` 이 흐른 답을 닫고 finalAnswer 를 새 상자에 다시 그려 매 턴 답이 두 번 보였다(응답 상한 200 중 절반이 중복). 비교 범위는 이 실행뿐이다(`streamStart` 에서 비운다) — 사용자가 같은 말을 두 번 해 같은 답이 오면 둘 다 보인다.
- `endStream(regenerationId?)` / `finalizeAssistantOutput()` — 스트림 종료 시 재생성(R) 버튼을 붙이고, 직전 응답과 접두 80자가 같으면 `duplicate-response` 클래스로 접어서 표시. 그 직전에 `tagTurnCheckpoint(msg.checkpointId)` 가 이 실행이 출력 묶음에 붙인(아직 표시가 없는) 요소마다 `data-run`(실행 번호)과 `data-checkpoint`(호스트가 `streamEnd` 에 싣는 되돌리기 체크포인트)를 적는다 — **실행 단위**다. 자동 이어쓰기 · Continue · 대기열 실행은 같은 article 을 쓰므로 article 에 적으면 마지막 실행만 되감아도 전체가 흐려졌다(독립 검토 review18-ui, V-BUG-004).
- `applySessionRewind(rewind)` / `setRunBadge(first, id, undone)` / `syncPromptUndone(article)` — (QA 2026-10-22, V-BUG-004) `sessionRestored.rewind` 가 오면 그 체크포인트의 요소가 화면에 있을 때 **다시 그리지 않고** 표시만 바꾼다: undo 는 그 실행부터 뒤의 체크포인트 요소에 `.undone-turn`(흐리게)과 실행마다 `.undone-badge`(`turn.undone`, `data-run="badge"` 로 다음 실행에 섞이지 않음)를, redo 는 그 실행만 거둔다. 사용자 말풍선은 그 묶음의 첫 체크포인트 실행이 되감겼을 때만 흐린다. 화면에 없으면 `false` → 종전처럼 `messages` 로 다시 그린다. 호스트가 `rewind` 를 결과 카드(`slashResult`)보다 먼저 보내므로 어느 쪽이든 결과 메시지는 남는다.
- `renderProgress(event)` / `appendContinueAction(event)` / `continuationReason(stopReason)`(Plan 167 F-03: `context_budget_exceeded` 갈래는 런타임 i18n 키 `continue.contextBudgetExceeded` 를 `t()` 로 말한다 — 보내기 전에 멈췄고 /compact · 새 대화 · 첨부 줄이기를 권한다) — 진행 상황 카드와, 미완료 실행에 대한 "Continue" 버튼(`continuationResume` post) 렌더링. `stopReason`별로 사람이 읽을 문구를 매핑. `incompleteRun.hint === "modelMissing"` 이면 `t("continue.modelMissing")`(모델 목록 · Manage Server Profiles 안내)를 쓴다 — 예전에는 모델 미설정에도 "provider stream error … connection" 이라고 말했다(V-BUG-003).
- `case "error"` — 방금 그린 `failure` 카드와 같은 문장(`lastFailureMessage`, 카드가 실제로 그려졌을 때만 기록)이면 Error handling 카드를 또 붙이지 않는다. 엔진이 provider 실패를 failure · error 로 두 번 내 같은 오류가 두 장 보였다(V-BUG-003).
- `updateContextGauge()` / `fmtTokens(n)` — 하단 context-window 도넛(SVG `stroke-dashoffset`)을 `contextUsedTokens/contextMaxTokens` 비율로 갱신, 75%/90% 임계값에서 `.warn`/`.full` 클래스 전환. (Plan 167 F-12) 툴팁은 분모(창)의 출처도 말한다 — 알려진 출처(허용 목록 `CONTEXT_WINDOW_SOURCES` 5개 — 모르는 값은 라벨 없이 둔다. 독립 리뷰 L-13(4))면 `label.contextWindowSource.<출처>`, 창을 아무도 말하지 않았으면(`windowState === "unknown"`) 활성 프로필 엔진(`contextProfileEngine`)이 openai-compat 일 때만 `label.contextWindowUnknownProbe`("창 크기 모름 — 프로필에 창 크기를 적으세요. 서버 계측(contextWindow.serverProbe)이 꺼져 있으면 켜서 …"), 아니면 `label.contextWindowUnknown`("창 크기 모름 — 프로필에 창 크기를 적으세요")을 `Context: used / max (pct%) · <문구> — click to /compact` 뒤에 붙인다.
- `openSessionModal()` / `closeSessionModal()` / `renderSessionList(sessions)` / `relativeTime(iso)` — "+" 버튼이 여는 세션 히스토리 모달(host에 `requestSessionList` post → `sessionList` 메시지로 채움). `relativeTime`은 `Intl.RelativeTimeFormat`으로 "3분 전" 같은 문구 생성(미지원 시 날짜로 폴백).
- `openSettingsModal()` / `closeSettingsModal()` — "S" 버튼이 여는 설정 모달(VS Code 설정 열기/내보내기/가져오기 3개 액션).
- `renderUsage(event)` / `renderRetry(event)` / `renderRecovery(event)` / `renderContextWindow(event)` / `renderPromptDelivery(event)` / `renderFailure(event)` / `renderTaskState(event)` / `renderAgentStatus(event)` — 각 `HostToWebview` 이벤트 타입을 카드로 렌더링하는 전용 함수들. `renderContextWindow`는 상태가 `"blocked"`일 때만 실제 카드를 띄우고, 그 외에는 게이지만 조용히 갱신. (Plan 167 F-12) 이 이벤트의 `maxTokens`(압축 판단과 같은 창)와 `windowSource` · `windowState` 를 분모와 출처로 받아 `contextMaxFromRun` 을 세운다. 그 뒤에 오는 `usage` 와 호스트의 `init` · `settingsChanged` 가 싣는 값은 같은 프로필에서는 이 분모를 덮지 않는다. `renderRetry` 제목의 분모는 `event.total`(최대 시도 횟수)이 있을 때만 쓴다 — `Retry 2/5`, 모르면 `Retry 2`(V-BUG-006, 예전에는 현재 번호가 분모라 "Retry 2/2").
- `renderWorkflowStatus(workflows)` / `renderStagePipeline(stages)` — 워크플로 카드(스테이지 파이프라인 칩, 취소/재개 버튼)를 **워크플로 id별로 하나씩** 유지하며 in-place 갱신(`workflowEls` Map). `wf.status==="active"`일 때만 heartbeat 기반 "마지막 활동 Ns 전" 라인(`renderWorkflowDetailText`, 5초 간격 `setInterval`로 갱신)을 보여준다. `ultragoal`은 아티팩트 전용(루프 없음)이라 취소 버튼을 만들지 않는다.
- `renderGoalEvent(event)` / `renderPlanEvent(event)` / `renderMultiEditEvent(event)` / `buildMultiEditTable(container, tasks)` / `renderLaneEvent(event)` / `renderUserMessage(event)` — goal/plan/multi-edit/lane/user-message 이벤트를 각각의 전용 카드로. `renderPlanEvent`는 `updateRevision`이 있는 종결 상태(paused/completed/failed)를 키로 삼아 같은 리비전의 중복 렌더링을 스킵.
- `tokenMetaOf(event)` — goal · plan 카드의 토큰 표시 조각을 돌려준다. `tokenEstimateUsed` 가 숫자가 아니면 빈 문자열, 있으면 ` | ~<사용>k/<예산> tok` 이고 예산은 `tokenBudget > 0` 이면 `<예산/1000 반올림>k`, 0 · 없음이면 `∞` 다(`~5k/∞ tok`). 종전에는 예산 0 을 `0k` 로 그려 다 쓴 것처럼 보였다(토큰 예산 0 = 무제한). 양수 예산의 표시는 종전과 같다. `renderGoalEvent` · `renderPlanEvent` 가 부른다. 시험은 `test/qa-token-budget-unlimited.test.ts` (f).
- `renderUserQuestion(event)` / `chooseQuestion(record, answer)` / `setQuestionState(record, status, message)` — 질문 카드: 옵션 버튼 + "Custom answer…" 토글로 자유 입력, `timeoutMs`가 있으면 1초 간격 카운트다운(`setInterval`)을 표시.
- `renderToolStart(toolUse)` / `renderToolEnd(toolUse, result)` / `formatToolInput(toolUse)` / `formatToolResult` / `formatCommandToolResult` / `sectionValue` / `exitValue` — 도구 호출/결과 카드. bash/powershell은 `formatCommandToolResult`로 Command/Shell/Exit/Stdout/Stderr를 구조화하고, 출력이 전혀 없는데 exit code도 없으면 "명령이 실행되지 못했을 수 있다"는 안내를 덧붙인다. QA1029 VSCODE-R2-001 · VSCODE-BUG-011: `result.refused === true`(호스트 `toolErrorWasNotRun` 이 정한 "실행 전 거절")면 `formatToolResult` 가 맨 먼저 `Command: …` + `🚫 사유`(셸) / `🚫 사유`(그 밖)로 그리고 위 안내를 붙이지 않는다.
- `renderPermissionRequest(request)` / `choosePermission(record, decision)` / `setPermissionState` / `renderPermissionResolved` / `renderPermissionDenied` / `renderPermissionCanceled` / `findPermissionByToolUseId` — 권한 카드 전체 생명주기. `request.critical`이면 "Allow Always" 버튼을 DOM에서 제거.
- `send(event)` / `promptMode(event)` — 전송 버튼/Enter 처리. 실행 중이면 `queuePrompt`, 아니면 `prompt`/`promptWithFile`을 post. `promptMode`는 Ctrl/Cmd+Enter → `"abort-redirect"`, Shift+Enter → `"inject"`(단, Enter 자체는 줄바꿈이라 별개로 처리됨), 기본 `"queue"`.
- `renderAttachments()` / `readFile(file)` — 첨부파일 칩 렌더링과 `FileReader.readAsDataURL` 기반 파일 읽기.
- 이벤트 리스너 블록 — input(자동 높이 조절 `autosize`, vim 모드 진입/탈출, Enter 전송), send/stop/vim/voice/attach/paste(이미지 붙여넣기), newChat("+"는 이제 바로 새 채팅이 아니라 세션 모달을 염), context gauge 클릭(`/compact` 실행, 1.2초 디바운스), settings/export/engine/skills 버튼, mode/model select change, 코드 블록 "Copy" 버튼(클릭 위임).
- `ConnectMessaging.onMessage((msg) => {...})` — **host→webview 메시지의 중앙 스위치**. `HostToWebview`의 거의 모든 variant를 처리하며, `progress` 이벤트 중 `updateKey`가 있는 것 외에는 매 메시지마다 `finalizeUpdateKeys()`로 이전 in-place 카드를 정리한다.
- `renderLegacyRuntimeEvent(event)` — 구버전 `runtimeEvent` 래퍼(text-delta/tool-call/permission-request/user-question/retry/error/status/session/goal/plan 등)를 위 함수들로 재매핑하는 호환 레이어.
- `setQueueState(message)` / `stringify(value)` — 상태바 옆 큐 칩("running · queue: N") 갱신, JSON 직렬화 헬퍼.

**로직 설명**: 파일 최상단에서 `ConnectMessaging.post("ready"/"i18n:get"/"getModels")`를 즉시 호출해 host에 초기 데이터를 요청한다. 이후 모든 상태(스트리밍 중인 응답 요소, 도구/권한/질문/워크플로 카드 참조)는 모듈 스코프 변수와 `Map`으로 관리되며, `resetOutputSequence()`가 새 턴 시작 시 이를 일괄 초기화한다. 렌더링 함수 대부분은 "이미 있으면 in-place 갱신, 없으면 새로 생성" 패턴을 반복해 같은 이벤트가 여러 번 와도(폴링성 스냅샷) DOM 카드가 계속 쌓이지 않게 한다.

---

### `src/ui/webview/messaging.js`

**역할**: `acquireVsCodeApi()`를 감싸 host와의 메시지 송수신을 큐잉하는 아주 작은 브리지. `main.js`가 아직 리스너를 등록하기 전에 host가 먼저 보낸 메시지(초기 `init`/`restoreMessages` 등)를 잃어버리지 않도록 큐를 둔다.

**주요 export**: 전역 `window.ConnectMessaging` 객체.
- `post(type: string, payload = {}): void` — `vscode.postMessage({ type, ...payload })`.
- `onMessage(handler: (data) => void): void` — 핸들러를 등록하고, 그 전에 쌓여 있던 큐를 즉시 flush(각 메시지를 handler에 순서대로 전달, 에러는 `console.error`로만 기록).

**로직 설명**: 모듈이 로드되는 즉시 `window.addEventListener("message", ...)`를 걸어 `handler`가 아직 없으면 `queue.push(event.data)`, 있으면 바로 호출한다. `main.js`는 파일 맨 끝에서 `ConnectMessaging.onMessage(...)`를 한 번만 등록한다.

---

### `src/ui/webview/formatter.js`

**역할**: 어시스턴트 응답 텍스트를 HTML로 변환(마크다운 서브셋 + 매우 단순한 코드 하이라이팅 + XSS 이스케이프). 전역 `window.ConnectFormatter`로 노출.

**주요 export**:
- `escapeHtml(value): string` — `div.innerText = value` → `div.innerHTML`을 읽는 방식으로 HTML 이스케이프.
- `formatMarkdown(text): string` — 처리 순서: (1) 닫히지 않은 코드펜스(홀수 개의 `` ``` ``)면 닫아준다 (2) `<tool_use>`/`<tool_result>` 커스텀 태그를 카드 HTML로 변환해 `blocks` 배열에 "스탬프"해두고 자리에 `@@BLOCK_n@@` 플레이스홀더를 남긴다(이스케이프 전에 미리 안전한 HTML로 확정) (3) 코드펜스(` ```lang\n...``` `)를 `highlight()`로 하이라이팅한 `<pre><code>` + 복사 버튼으로 변환, 같은 방식으로 스탬프 (4) 인라인 코드(`` `code` ``)도 스탬프 (5) 남은 텍스트 전체를 `escapeHtml`로 이스케이프한 뒤 `**bold**`와 `[label](http(s) URL)` 링크(`safeHttpUrl`로 스킴 검증)만 치환하고 개행을 `<br>`로 (6) 마지막에 `@@BLOCK_n@@` 플레이스홀더를 실제(이미 안전한) HTML로 되돌려 넣는다.
- (내부) `highlight(code): string` — 주석/문자열 리터럴/키워드(const, let, function, if, def, self 등 JS+Python 혼합 키워드셋)/불리언·숫자 리터럴에 인라인 `<span style="color:...">`을 씌우는 정규식 기반 최소 하이라이터.
- (내부) `safeHttpUrl(value): string` — `http:`/`https:` 스킴만 허용(그 외는 빈 문자열 → 링크 대신 라벨만 남음). `&amp;`를 `&`로 먼저 복원한 뒤 `URL` 생성자로 파싱.

**로직 설명**: "코드/툴 블록을 먼저 안전한 HTML로 확정하고 플레이스홀더로 치환 → 나머지 텍스트만 이스케이프 → 마지막에 플레이스홀더 복원"이라는 순서 덕분에, 코드 블록 안의 `<`/`>`/`&`가 이중 이스케이프되지 않으면서도 사용자가 입력한 일반 텍스트는 항상 이스케이프된다.

---

### 파일 간 관계 요약

```
WebviewHtml.ts (renderWebviewHtml) ──generates──> HTML sent to the webview
        │                                         (index.html은 동일 구조의 정적 참고본)
        ▼
  <script> messaging.js  → window.ConnectMessaging (postMessage 큐잉)
  <script> formatter.js  → window.ConnectFormatter  (마크다운/하이라이팅)
  <script> main.js       → 위 둘을 사용해 DOM 렌더링 + 이벤트 처리
        │
        ▼ postMessage (WebviewToHost, types.ts)
  SidebarChatProvider.onWebviewMessage (explan/13-ui-core.md)
        │
        ▼ webview.postMessage (HostToWebview, types.ts)
  main.js의 ConnectMessaging.onMessage 스위치
```

## Plan 130 §13 — Think Mode selector 어포던스 (v8.3.9)

- **S-01/S-02 (`main.js` `renderThinkMode`)**: 개별 `<option>`을 disabled로 만들던 코드(`optOn.disabled`/`optAuto.disabled = restrictedToOff`)를 제거했다. disabled 옵션은 native select가 클릭을 조용히 무시하고("환경 변경 시 클릭 불가"), 선택된 옵션이 disabled면 일부 webview 테마에서 빈 표시/무반응이 된다. 이제 세 옵션 모두 항상 선택 가능하고 `select.value = configuredMode`로 표시 값은 언제나 유효한 enabled 옵션이다. 미지원 프로필에서 ON/AUTO를 고르면 host `SidebarChatProvider.setThinkMode`의 availability-guard가 거부하고 `postThinkModeState`로 authoritative 상태를 재전송해 selector를 복원한다.
- **S-03 (`renderThinkModeBadge`)**: `#thinkModeBadge`에 사유를 인라인으로 표시한다 — busy(실행 중), unsupported, blocked, conditional 각각에 대해 i18n 문자열을 넣고, 배지가 있을 때만 `aria-describedby="thinkModeBadge"`를 select에 건다(색상 단독 의존 금지). 배지가 비면 `aria-describedby`를 제거.
- **S-04**: `unsupported` 배지 문구는 "N/A"(en)/"해당 없음"(ko) — 추론은 하지만 Connect Think Mode(Anthropic budget)가 적용 불가한 provider라는 뜻을 오해 없이 전달. 판정 로직(`resolveThinkModeViewState`)은 불변.
- **HTML/CSS/i18n**: `index.html`·`WebviewHtml.ts` 두 소스에 `<span id="thinkModeBadge">` 추가(select 다음, `#contextGauge` 앞), `main.css`에 `.think-mode-badge`(기본 숨김, `.has-badge`일 때 표시) 스타일, `en.ts`/`ko.ts`에 `thinkMode.badge.*` 문자열.

## 10회차 권장 1~3 + R10-4 (2026-08-24)

### `sendPromptFromExtension`이 `ready`를 기다린다 (R10-2)

`post`는 `this.view?.webview.postMessage(...)`라 뷰가 없으면 조용히 버린다. 예전 구현은
**보낸 다음** `chatView.focus`를 불렀으므로 첫 호출은 언제나 유실됐다.

순서를 맞바꾸는 것으로는 부족하다 — 뷰 객체가 생겨도 웹뷰 스크립트가 로드 중이면 받는 쪽이
없다. `pendingInjectedPrompt`에 붙들었다가 웹뷰가 보내는 `ready`에서 흘린다.

- `flushInjectedPrompt()`는 **읽자마자 지운다.** `ready`는 사이드바를 숨겼다 열 때마다 새로
  오고, `injectPrompt`는 웹뷰에서 곧바로 `send()`까지 간다.
- `postInit()` **뒤에** 흘린다. 그쪽이 `restoreMessages`로 대화를 다시 그린다.

### `explainSelection`이 말한다 (R10-7·R10-8)

무반응이던 두 `return`이 `showWarningMessage`를 띄운다. 문구와 주입 프롬프트 모두 사전
(`command.explain.*`)에서 오고 `hostLanguage()`로 고른 언어를 따른다.

### 표시 언어 해석 (R10-3)

| 층 | 하는 일 |
| --- | --- |
| `src/i18n/index.ts` `resolveLanguageSetting` | 순수 해석. `auto`면 호스트 로캘의 `ko` 접두사를 본다 |
| `src/ui/hostLanguage.ts` | VSIX 전용. `vscode.env.language`를 넘긴다 — `vscode`를 아는 유일한 언어 조회 지점 |
| `src/cli/ttyRenderer.ts` 생성자 | CLI. `Intl.DateTimeFormat().resolvedOptions().locale`을 넘긴다 |
| `webviewI18nBundle` · `localizeRuntimeMessage` | **계약 불변**: `"ko"`면 한국어, 나머지는 영어 |

`src/types/vscode-shim.d.ts`에 `env.language`가 추가됐다. 그것이 없어서 이 기능이 컴파일조차
될 수 없었다.

### 좁은 사이드바 (R10-1)

`main.css`의 `@media (max-width: 380px)` 한 블록. `.topbar`·`.toolbar`·`.composer-footer`·
`.composer-actions`에 `flex-wrap: wrap`, `.brand`는 감춘다. **아무 버튼도 숨기지 않는다** —
대체 경로가 없는 것이 다섯이고, vim/voice는 설정으로 켜야 나타난다.

### `memory.md` 보고 (R10-4)

`CliHarness.memoryLogLine(workspaceRoot, settings)` — 설정이 꺼져 있으면 그렇게 말하고,
켜져 있으면 경로·존재 여부·gitignore 여부를 한 줄로 낸다. 읽기만 한다.

## 종합 QA 2026-10-17 — 웹뷰 화면 상한 (VSIX 웹뷰 메모리)

긴 `/plan-execute`(도구 1,000회 이상)에서 사이드바 웹뷰 렌더러가 메모리 한계에 닿아 사라지고 패널이 회색이
되던 결함의 수정. 원인은 웹뷰에 상한이 없던 것이다(카드 무한 누적 · 도구 결과 전문 DOM · 이벤트마다
`scrollHeight` · 조각마다 답 전체 재파싱). 데스크톱 `appendCappedEvent.ts`(Code 500 · 생략 표식)와 같은 방침을
이 구조에 맞게 옮겼다. VS2022 호스트는 같은 `main.js` 를 쓰므로 함께 고쳐진다.

**상수** (`main.js` 상단): `MAX_ACTIVITY_CARDS = 500`(데스크톱 Code `MAX_EVENTS_PER_RUN` 과 같은 값 — 도구 호출 하나 =
카드 하나), `MAX_RESPONSE_CARDS = 200`(응답 글 블록, 별도 상한), `CARD_PRUNE_BATCH = 32`,
`TOOL_OUTPUT_PREVIEW_CHARS = 8 KiB`, `STREAM_INCREMENTAL_MIN_CHARS = 4 KiB`, `STREAM_FORCE_FREEZE_CHARS = 16 KiB`.
설정 키는 만들지 않았다(§8.3.3 — 사용자가 고를 이유가 없는 안전 한도). 처음에 있던 훑기 한도 `CARD_PRUNE_SCAN_LIMIT = 64`
는 독립 검토(H-1)로 지웠다 — 보호 카드가 64장을 넘으면 정리가 영영 멈췄다.

### 카드 상한

- "카드" = `.output-sequence` 직계 자식 `.task-entry`(머리)와 다음 머리 전까지의 형제들(`cardNodes`).
  `appendTaskEntry` 가 머리에 `_cardKind`(=`options.kind`)를 달고 `enforceCardCap()` 을 부른다.
- `enforceCardCap()` — 마지막으로 센 값 + 그 뒤 붙은 수가 상한을 넘을 수 있을 때만 `collectCardHeads()` 로 센다.
  넘었으면 `pruneOldestCards(heads, wantResponse, n, forceLive)` 로 상한보다 `CARD_PRUNE_BATCH` 아래까지 오래된
  것부터 지운다(활동 카드와 응답 글을 따로, 훑기 한도 없음). 방금 붙은 맨 끝 카드는 고르지 않는다. 보호 카드 때문에
  상한 아래로 못 내렸으면 `cardCheckBackoff`(= 한 묶음) 동안 다시 세지 않는다 — 매 추가마다 O(카드 수)로 세지 않게.
  **안전판**: 정리 뒤에도 활동 카드가 상한의 두 배(1,000)를 넘으면 `forceLive` 로 "live" 카드까지 오래된 것부터 접는다.
- `resetCardCounters()` — 세 계수를 비운다. chat 을 통째로 비우는 `restoreMessages` · `clearChat` · `sessionRestored`
  에서만 부른다(새 실행의 `resetOutputSequence` 에서는 이전 article 이 남아 있으므로 부르지 않는다 — 부르면 실제보다 작게
  세어 상한을 200 장 넘게 지나친다).
- `cardProtection(head, nodes)` → `"user" | "live" | "none"`.
  - `"user"`(언제나 남김): 지금 흐르는 답(`assistantOutputEl` · `responseEntryEl`), 접기 요약, 답을 기다리는
    승인/질문(`paused`/`pending`).
  - `"live"`(안전판에서만 지움): 끝나지 않은 도구(`_toolId` 가 `toolTaskEls` 에 있음), 끝나지 않은 제자리 갱신 카드
    (`_liveCard`: 워크플로 · 레인 · 멀티에딧 — `completed|failed|canceled|cancelled|paused` 이면 끝난 것), `updateKeyEls`,
    진행 중 워크플로 줄, 아직 누를 수 있는 `.continue-output` 버튼, 그 plan 의 **가장 최근** 멈춤 카드에 남은 되살리기
    버튼(`planRecoveryEls`).
  - `.running` 클래스로는 판단하지 않는다(진행 · 재시도 카드는 끝나도 running 으로 남는다).
- 취소된 워크플로(`cancelled`)는 `task-entry canceled` 로 그린다 — 예전에는 running 으로 그려 진행 중처럼 보였고 지워지지도 않았다.
- `noteElidedCard(sequenceEl, forcedLive)` / `renderElidedMarker(marker)` — article 맨 앞 `.output-elided` 표식 **하나**에
  접힌 수(`_count`)와 강제로 접은 수(`_forced`)를 더한다. 문구는 `output.elided` + (강제가 있으면) `output.elidedLive`
  (ko/en, `{count}`), 언어를 바꾸면 `applyI18n` 이 다시 쓴다.
- 지운 머리의 `_taskKey`(appendTaskEntry 가 단다)를 `taskKeys` 에서 놓는다 — 같은 키의 카드(같은 명령 앞부분이 키인
  레인, 다시 살아난 워크플로)가 맨 아래에 새로 생긴다. 새 워크플로 카드는 값이 `null` 인 버튼 키(`id` · `resume-id`)를 지워
  취소 · 재개 버튼이 다시 붙는다.
- `forgetDetachedCards()` — 지운 노드를 붙든 지도 항목을 놓는다(`toolOutputEls` · `toolUsesById` · `toolTaskEls` ·
  `permissionEls` · `questionEls`(타이머 정리) · `laneEventEls` · `multiEditEls` · `planRecoveryEls` · `workflowEls` ·
  `workflowDetailShown`; 워크플로 버튼 · 이어가기 지도는 "이미 붙였다" 표시로도 쓰이므로 키를 남기고 값만 놓는다).
- 남아 있는 무한 집합(카드 수와 무관한 작은 문자열): `hiddenTaskKeys`(출력 접기 설정이 켜져 있을 때 숨긴 카드의 키),
  `workflowCancelShown` · `continueShownByTask` 의 키(워크플로 · 작업 수만큼), 숨김 상태에서 `null` 로 들어간
  `toolOutputEls` 항목과 그 `toolUsesById` 입력. 모두 새 대화(`resetOutputSequence`)에서 비워진다.
- 지우는 것은 화면뿐이다. 웹뷰는 DOM 내용을 호스트로 돌려보내지 않고, 대화는 세션에, 실행은 `LOG/` 실행 로그에
  남으며, 내보내기(`/export`)는 세션에서 만든다.

**큰 도구 결과**: `appendTaskOutput` 이 `.tool-output` 이면 `setToolOutputText(el, text)` 로 넣는다(`renderToolEnd` 도
같은 함수). 8 KiB 를 넘으면 앞부분(`toolOutputPreview`, 서로게이트 쌍 경계 보존)만 DOM 에 넣고 전문은 JS 문자열
`_fullText` 로 들고, `<pre>` 바로 뒤 형제 `button.tool-output-more`(`aria-expanded`)가 펼침/접기를 한다
(`renderToolOutputMore`, 문구 `output.showMore`/`output.showLess`). 작은 결과에는 손잡이가 없다.

**그리기 묶음**: `scrollToBottom()` 은 더 이상 즉시 `scrollHeight` 를 읽지 않고 `requestRenderFrame()` 으로 프레임당
한 번 내린다(`runRenderFrame` — 다음 프레임에 한 번 더 맞춤: `content-visibility` 자리표시 높이 보정).
`appendAssistantOutput` · `appendReasoning` 은 `_raw` 만 늘리고 `pendingAssistantEl` · `pendingReasoningBody` 에 표시해
프레임에서 그린다(`flushPendingRenders`). 숨겨진 웹뷰에는 프레임이 오지 않으므로 `finalizeAssistantOutput` 이
기다리던 그리기를 먼저 비운다.

**증분 답 렌더**: `renderStreamingAssistant(el)` — 4 KiB 이상이고 `canStreamIncrementally`(`<think>` · 도구 태그 ·
JSON 문자열 답이 아님)면, `settledStreamBoundary(raw, from, fenceOpen)` 가 고른 끝(`{ end, fenceOpen }`)까지를
`.assistant-stream-block` 으로 한 번만 그려 얼리고 그 뒤 꼬리(`.assistant-stream-tail`)만 매 프레임 다시 그린다.

- 고르는 순서는 다음과 같다. 빈 줄은 `\r?\n\r?\n` 이라 CRLF 답도 얼린다.
  1. 코드 울타리(```` ``` ```` 개수)가 닫힌 마지막 빈 줄.
  2. 앞에서 울타리를 넘겨받은 상태면 마지막 빈 줄.
  3. 그래도 꼬리가 `STREAM_FORCE_FREEZE_CHARS`(16 KiB)를 넘으면 마지막 빈 줄(없으면 마지막 줄 끝).
- 인라인 코드 · `**` 의 짝은 보지 않는다(검토 M-1 — 짝 없는 백틱 하나가 얼리기를 끝까지 막아 185 KB 답을 150배
  파싱했다). 경계를 넘는 인라인 서식은 흐르는 동안만 어긋난다.
- 울타리가 열린 채 얼렸으면 `_fenceOpen` 을 들고, 다음 조각 앞에 여는 줄을 붙여 그린다(`renderStreamPiece`).
- 모든 조각이 같은 `formatMarkdown` 을 지나므로 이스케이프 규칙은 그대로다.
- 증분 조건이 아니면 `renderAssistantFull(el, text)` 로 그린다(예전과 같은 통째 렌더 — `replaceAssistantOutput` ·
  `setFinalAnswer` 도 이것).
- 답이 끝나면 `finalizeAssistantOutput` 이 한 번 통째로 다시 그려 최종 DOM 은 통째 렌더와 같다.

**CSS** (`main.css`): `.output-sequence` 를 grid → `display: flow-root` + 형제 위 여백 6px(출력의 아래 여백 4px 와
겹쳐 6px — grid 의 10px 보다 4px 좁다), `.output-sequence > :not(.output-elided)` 에 `content-visibility: auto` +
`contain-intrinsic-size: auto 48px`(도구 출력 160px), `.output-elided`, `.tool-output-more`. 도구 출력 상자의
`max-height: 260px; overflow: auto` 는 유지했다(앞 8 KiB 만 들어 있고, 화면 밖이면 `content-visibility` 가 건너뛴다).

**시험**: `test/webview-dom-cap.test.ts` — `main.js` 를 jsdom 의 실제 마크업 위에서 돌린다(qa54 · qa55 와 같은 방식).
3,000 도구 호출 후 카드 · DOM 상한과 표식 하나 · 접힌 수 일치, 진행 중 도구 · 대기 승인 보호, 100 KiB 결과의 접힘/펼침,
조각마다 전체 재파싱하지 않음(파싱 글자 < 답 길이 × 3), 열린 코드 울타리 · 마크업 조각 경계의 정확성 · 안전성,
프레임 전 종료 시 답 보존, 이벤트당 `scrollHeight` 읽기 없음, 언어 전환 시 표식 재작성. 독립 검토 후속 7건:
끝나지 않은 레인 70 + 도구 1,500 → 카드 ≤ 600(H-1), 끝나지 않은 레인 1,100 → 강제 접기와 그 문구(H-1 안전판),
취소된 워크플로의 상태 · 지워짐(L-4), 짝 없는 백틱 · `2**10` · 네 백틱 · CRLF 답의 파싱 < 3배 · 프레임당 ≤ 24 KiB · 최종
DOM 이 통째 렌더와 같음(M-1), 지운 레인 · 워크플로와 같은 키의 재생성(M-2), 최근 plan 되살리기 버튼 보호(L-3),
`sessionRestored` 뒤 새 실행이 화면에 그려짐(L-5).

## Plan 167 F-12 — 게이지 분모를 압축 판단 창과 같게 (2026-10-23)

**문제**: 게이지 분모가 설정 상한(`contextWindow.maxTokens`, 기본 200,000)이었고 압축 판단의 창(`resolveWindow` — 모델별 선언 · 프로필 선언 · 서버가 알린 값 · 학습값)과 달랐다. 프로필이 창을 적어도 화면의 %와 압축이 시작되는 지점이 어긋났다.

**엔진**: `ConversationRuntime` 의 `contextWindow` 이벤트(run 시작 · 실행 중 압축)와 `/compact` 의 같은 이벤트가 `maxTokens = resolveWindow(...).tokens` 를 싣고 `windowSource`(`profile-declared` · `profile-model-declared` · `server-reported` · `adaptive-learned` · `configured-ceiling`)와 `windowState`(`known` | `unknown`)를 함께 싣는다. `RuntimeEventForwarder` 가 이벤트를 펼쳐 전달하므로 웹뷰 쪽은 새 메시지 종류가 없다. `/compact` 는 서버 계측 값 없이 같은 입력(프로필 · 설정)으로 푼 창이다.

**호스트의 실행 전 대체 분모**: `src/ui/host/WebviewState.ts` 의 `gaugeFallbackMaxTokens(settings)` = `resolveWindow(activeProfile(settings), undefined, settings.contextWindow).tokens`. 서버 계측 · 학습값은 실행이 알아야 하므로 빠진다. `SidebarChatProvider`(`init` · `settingsChanged` · Think Mode 재전송의 `contextMaxTokens`, 이벤트 전달기의 `maxTokens`), CLI `renderUiInit` · `renderUiSettingsChanged`(VS2022 의 `ui-init`), `WebviewRenderer` 생성자가 같은 함수를 쓴다.

**웹뷰(`main.js`)**: 상태 `contextMaxFromRun` · `contextProfileKey`(= 활성 프로필 `id` + `\u0000` + `model`) · `contextWindowSource` · `contextWindowState`. 실행이 알린 창이 오면 `contextMaxFromRun` 이 서고, `usage` · `init` · `settingsChanged` 의 호스트 값은 그동안 분모를 바꾸지 않는다. `init`/`settingsChanged` 는 활성 프로필의 `engine` 도 `contextProfileEngine` 으로 기억하고, 다른 프로필 키를 싣고 오면 실행이 알린 창(`contextMaxFromRun` · 출처 · 상태)을 비워 호스트의 새 대체값으로 돌아가고, 다음 실행이 다시 알릴 때까지 그 값을 쓴다.

**대화 다시 열기**: `SessionView.displayMessages` 는 user 턴을 엔진 판정 `isRealUserTurn`(합성 턴 · 훅 문맥 · 계획 단계 프롬프트 · `/goal` 회차 프롬프트 · 압축 앵커가 아님)으로 걸러 말풍선에서 뺀다(독립 리뷰 L-12 — 처음에는 앵커만 걸렀다). 데스크톱은 앵커를 "압축 전 요청" 카드로 보이지만(`19-desktop-gui.md`) **VSIX/CLI 웹뷰는 앵커를 숨기는 그대로이고 카드는 미반영**이다. 사람이 친 글의 사본이라 그리면 같은 질문이 하나 더 생긴다(데스크톱 `visibleTranscript` 와 같은 결함의 VS Code · CLI 쪽).

**시험**: `test/qa167-f12-gauge-window.test.ts` 의 V-38(이벤트 분모와 출처 — 프로필 선언 · 모델별 선언 · 서버가 알린 값 · 모름의 네 경우, 그리고 `/compact`), 실행 전 대체 분모, 웹뷰 세 시험(이벤트 창이 분모가 되고 뒤따르는 usage 가 되돌리지 않음 · 같은 프로필의 설정 변경은 덮지 않고 프로필이 바뀌면 새 대체값 · 툴팁 ko/en). `test/qa167-f07-latest-instruction-protection.test.ts` 의 swept 시험이 `displayMessages` 의 앵커 제외를 지킨다. 목록은 `explan/16-tests.md`.

### Plan 167 F-01·F-03 — 송신 전 게이트가 웹뷰에 닿는 곳 (2026-10-23)

- **종료 카드**: 게이트가 막은 run 은 `stopReason: "context_budget_exceeded"` 로 끝나므로 `describeRunStop` 의 `CONTEXT_BUDGET_EXCEEDED`(ko/en, `retryable: false`, 하한 · 창 숫자 · 근거가 추정뿐이면 "추정만으로 차단" · 다음 행동)가 `[why]`/`[hint]` 로 그려진다(숫자는 치명 `error` 이벤트의 `formatBudgetExceeded` 문장에서만 읽는다). 한국어 표시 규칙은 `runtimeMessages.ts`, 이어서 하기 안내는 `continue.contextBudgetExceeded`(`en.ts`/`ko.ts`).
- **`output-cap` 상태 줄**: 게이트가 응답 한도(`max_tokens`)를 줄였을 때 한 줄을 낸다(같은 값은 한 번만). 웹뷰는 일반 `status` 로 그린다.

## Plan 169 — 도구 출력 게이트 envelope 표시 (2026-10-24)

`main.js` 의 `formatToolResult` 가 envelope 를 안다: `gateHolderOf(result)`(성공은 `result.data`, 실패는 `result.data.result` 에 `gate` 가 있으면 그 객체) → 문자열 결과를 감싼 `{ output, gate }` 면 `output` 을 문자열 결과처럼 그린다(V-21). `storedArtifactOf(result)` 는 `gate.original` 이 `stored:true` 이고 ID 모양(`art_<9>_<8hex>`)이 맞을 때만 `{artifactId, bytes}` — 그때 `withStoredLine` 이 본문 끝에 `Full output stored: 1.2 MB (art_…)` 한 줄을 붙이고, `renderToolEnd` 가 `syncArtifactCopyButton` 으로 출력 상자(또는 "전체 보기" 손잡이) 바로 아래 `button.tool-output-artifact`(누르면 ID 를 클립보드로)를 단다. bash 카드는 기존 필드(stdout · stderr · exitCode)를 그대로 그린다. 게이트가 꺼져 있으면 `gate` 가 없어 아무것도 바뀌지 않는다. CSS `.tool-output-artifact` 는 `.tool-output-more` 와 같은 모양.

### QA1029 T4 (2026-10-29)

- **모드 출처 표시:** `applyModeToSelect(mode, source)` 가 `renderModeSource` 를 부른다. 순수 함수 `modeSourceView(source, t)` 가 드롭다운 옆 `#modeSource` 표시의 글 · title 을 정한다. 작업공간에서 온 값이면 "작업공간", 가드에 버려졌으면 "작업공간 값 무시됨" 이다. 사용자 · 기본값이거나 호스트가 출처를 보내지 않으면 숨긴다.
- **복원:** `addRestoredMessage(item)` 가 복원 줄을 그린다. 사람 · 모델의 말은 `addMessage(text, role, true)` 로 그리며, 시각을 지어내지 않는다(빈 시각). `role: "tool"` 은 `✓/✗/⏹ 이름` 한 줄이다.
- **재시도:** `renderRetry` 는 한 출력 묶음 안에서 재시도 카드 하나(`retryEntryEl` · `retryOutputEl`)를 제자리 갱신한다(T2 인계).
