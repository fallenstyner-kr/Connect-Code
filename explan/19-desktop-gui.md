# Desktop GUI와 Cowork 실행 구조

> 📊 **시각화 버전**: 이 문서의 가독성 향상 HTML 버전이 [`explan/19-desktop-gui.html`](19-desktop-gui.html)에 있습니다.
> 브라우저에서 열면 목차 내비게이션·흐름 다이어그램·상태 배지·타임라인으로 구조를 파악할 수 있습니다.
> 내용이 충돌하면 이 마크다운이 정본입니다.

**2026-11-08 데스크톱 BUG-019 · 022 · 024 (소스는 `Debug/qa-20261105-autonomous/fix/desktop-178.patch` 로 보관):**

- `DesktopAgentRuntime.isPlanQueryCommand(text)` — `/plan-execute` 의 조회 형태(status · list · graph · pause · clear)인가. `runPlanExecute` 의 성공 판정과 `executeRuntime` 의 되돌리기 추적기 열기가 같이 쓴다. 조회 형태는 추적기를 열지 않으므로 `changeSummary` 가 없고 결과 카드("바뀐 파일은 없습니다")도 없다.
- `DesktopSettingsRepository.resetToDefaults()` — `RESET_PRESERVED_KEYS`(`profiles` · `activeProfileId` · `desktop.recentWorkspaces`)를 남기고 나머지 사용자 설정만 지운다. `clearedKeys` 는 남긴 키와 `$schemaVersion` 을 세지 않으며, 0 이면 사본을 만들지 않는다. IPC `settings.resetAll` 은 `backupFile`(사본의 파일 이름, 전체 경로 아님)을 더 보내고, `SettingsTransfer` 가 "앱 데이터 폴더의 recovery 폴더에 {file}" 로 말한다(`transfer.reset.backupAt`).
- `AgentConversationValue.markRunUndone(runId)` — 결과 카드 밖(변경 패널 `UndoablePanel`)에서 되돌린 실행을 `changeSummaryByRun[runId].undone` 에 적는다. 카드는 요약의 되돌림 상태가 바뀌면 다시 맞추므로 [다시 적용] 이 된다. 요약이 없는 실행(다른 대화 · 기록에서 그린 카드)은 건드리지 않는다.

## 범위와 상태

`desktop/`은 기존 VS Code 확장과 CLI가 쓰는 `src/` 런타임을 복제하지 않고 Windows Electron 앱의 host adapter를 제공한다. renderer는 파일 경로·비밀값·Electron API를 받지 않으며, main process와 agent utility process가 각각 권한과 실행을 분리한다.

이 문서는 현재 구현된 실행 경로를 설명한다. GUI_Plan 전체의 완료 선언은 아니다. Code multi-edit/workflow, rich editor/canvas, 일부 export 형식, 패키징·서명·업데이트는 아직 release gate를 통과하지 못했다. 최신 상세 판정은 `gui_replace/GUI_Implementation_Verification_Report_2026-07-29.md`를 본다.

## 파일과 책임

| 계층 | 핵심 파일 | 책임 |
| --- | --- | --- |
| Electron bootstrap | `desktop/src/main/main.ts`, `AppWindow.ts`, `securityPolicy.ts` | 단일 창, 보안 정책을 첫 navigation 전에 적용, custom protocol, supervisor, IPC router 조립 |
| Main capability boundary | `IpcRouter.ts`, `WorkspaceService.ts`, `FileHandleRegistry.ts`, `AssetUrlRegistry.ts`, `CoworkPdfExportService.ts` | zod IPC 검증, 활성 창 sender 검증, opaque handle 발급/소비, workspace trust, PDF export, asset preview capability |
| Utility process | `desktop/src/agent/main.ts`, `DesktopAgentRuntime.ts` | 기존 `createRuntimeEnvironment`를 통한 Code 실행, Cowork project/task/artifact/revision/provider 작업, 승인·질문 bridge |
| Preload | `desktop/src/preload/preload.ts`, `desktopApi.ts` | raw `ipcRenderer` 대신 타입화된 allowlist API와 envelope 해제 |
| Renderer | `desktop/src/renderer/` | Code/Cowork 탭, event reducer, approval/question UI, workspace trust action, artifact review surface |
| Shared Cowork core | `src/cowork/`, `src/engine/tools/impls/cowork/`, `src/providers/OpenAICompatImageProvider.ts` | project/task/artifact/revision/proposal, document/image domain contract, provider adapter, export renderer |

## 공통 요청 경계

```text
Renderer component
  → preload typed API
  → IpcRouter (sender + zod + opaque capability validation)
  → WorkspaceService / main-owned service 또는 AgentProcessSupervisor
  → DesktopAgentRuntime utility process
  → shared runtime / Cowork store / provider
  → typed event envelope
  → renderer event reducer and Code/Cowork UI
```

`IpcRouter.invokeAgent()`만 agent에 `workspaceRoot`, 설정, 일회성 safe-storage secret 값을 주입한다. renderer payload는 absolute path나 secret을 포함할 수 없다. 오류는 agent, main, renderer 사이에서 코드 기반의 공개 메시지로 정규화되어 path·provider response·stack을 반환하지 않는다.

### Workspace trust

새 workspace는 기본적으로 untrusted다. `DesktopAgentRuntime.assertWorkspaceTrust()`는 untrusted workspace에서 탐색/취소/읽기만 허용하고 Code 실행·저장·Cowork mutation을 거부한다. 권한 상승은 renderer boolean만으로 되지 않는다.

1. StatusBar의 **폴더 신뢰** 버튼이 `workspace.setTrust`를 요청한다.
2. `IpcRouter`가 main-process native confirmation dialog를 표시한다.
3. 사용자가 native dialog에서 확정한 경우에만 `WorkspaceService.setTrust()`가 recent workspace record를 갱신하고, main-owned audit log를 남긴다.
4. renderer는 main이 반환한 `WorkspaceSnapshot`으로 표시 상태만 갱신한다.

신뢰 해제는 권한 축소이므로 별도 상승 확인 없이 저장할 수 있다.

## Code 탭 흐름

### 파일 작업

`code.listDirectory`, `code.readFile`, `code.saveFile`, `code.search`는 `DesktopAgentRuntime`의 workspace-relative 함수로 연결된다.

- `resolveWorkspacePath()`는 lexical escape와 existing target의 realpath/symlink escape를 차단한다.
- 읽기·검색은 최대 파일 크기/결과 수/탐색 수를 제한한다.
- **정규식 검색은 에이전트 스레드에서 돌지 않는다**(`desktop/src/agent/regexLineMatcher.ts`, 2026-09-27).
  검색 한 번마다 `worker_threads` 워커 하나를 띄워 줄 매칭만 맡기고, 파일당 2초·검색 전체 10초를
  넘기면 `worker.terminate()` 로 끊고 `SEARCH_REGEX_TIMEOUT` 을 낸다. 종전에는 `(a+)+$` 같은 패턴 하나가
  에이전트 스레드를 붙잡아 다른 요청이 15초 넘게 멈췄고, 약 30초 뒤 하트비트 끊김으로 main 이
  에이전트 프로세스를 재시작해 돌던 런·터미널이 함께 끊겼다. 문법 오류는 워커를 띄우기 전에
  `INVALID_SEARCH_REGEX` 로 끝난다. 두 코드 모두 `publicIpcErrorMessage` 가 한국어 안내로 바꾼다.
  일반 문자열 검색은 전과 같이 같은 스레드에서 한다 — 역추적이 없어 멈출 수 없다.
- 저장은 base hash를 검증하는 compare-and-swap이며, stale editor가 기존 내용을 덮어쓰면 `FILE_CONFLICT`가 난다.
- renderer에는 `relPath`만 노출되고 root path는 전달되지 않는다.

### 탐색기 상호작용 (GUI_Plan 47)

`FileTree.tsx`. 클릭 규약은 파일 관리자의 것이다.

| 입력 | 파일 | 디렉터리 |
| --- | --- | --- |
| 좌클릭 1회 | 선택 + `connect-file-previewed` (뷰어만 따라옴) | 펼치기/접기 |
| 더블클릭 | 열기 + `connect-file-opened` (편집기 탭 + 뷰어) | 1회 클릭과 같음 (`event.detail > 1`로 두 번째 무시) |
| 우클릭 · ⋯ 버튼 · `Shift+F10` · `ContextMenu` | 컨텍스트 메뉴 (먼저 그 행을 선택) | 같음 |
| `Enter` | 열기 | 펼치기/접기 |
| `↑` `↓` `Home` `End` | 보이는 행 사이 포커스 이동 | 같음 |
| `→` | — | 접혀 있으면 펼치고, 펼쳐져 있으면 첫 자식으로 |
| `←` | 부모로 | 펼쳐져 있으면 접고, 아니면 부모로 |

두 이벤트가 다른 이유: `connect-file-opened`는 `EditorArea`가 탭을 여는 신호이고 뷰어도 함께
듣는다. 단일 클릭이 그것을 보내면 "선택"이 아니라 "열기"다.

포커스 모델은 roving tabindex다 — 트리 전체가 `Tab` 한 정거장이고 그 안은 방향키가 옮긴다.
행마다 정거장을 두면 저장소 파일 수만큼 `Tab`을 눌러야 트리를 벗어난다. 행의 ⋯ 버튼이
`tabIndex={-1}`인 것도 같은 이유이며, 키보드 경로는 `Shift+F10`이다.

메뉴 구성과 화면 밖 보정은 컴포넌트가 아니라 `explorerMenu.ts`에 있다.

| 함수 | 하는 일 |
| --- | --- |
| `menuItemsFor(target, capabilities)` | 파일/디렉터리/빈 공간별 항목. 대상 종류가 entry인데 `relPath`가 비면 **빈 배열** — 모든 항목이 작업공간 루트에 대해 해석되기 때문 |
| `clampMenuPosition(point, size, viewport)` | 가장자리에서 뒤집고, 뷰포트보다 큰 메뉴는 원점으로 클램프 |

메뉴 헤더(이름 · 크기 · 수정 시각)는 `code.entryStat`이 채운다. 메뉴가 그려진 **뒤에**
비동기로 채우며 기다리지 않는다 — 캡션 하나 때문에 메뉴가 멈칫하는 편이 캡션이 없는 것보다
나쁘고, 읽기에 실패하면 헤더를 빼고 만다. 크기 표기는 `formatBytes`(순수, 이진 단위, 바이트는
소수점 없음)이고, 시각은 컴포넌트가 `toLocaleString`으로 만든다 — 로케일·시간대에 의존하는
문자열은 테스트가 통제할 수 없는 값이라 순수 모듈에 두지 않았다.

같은 IPC를 폴더 삭제 확인이 읽는다. 세 가지가 규약이다: 직속 항목만 센다(재귀는 확인
대화상자 하나에 수십만 항목을 걷는다), 트리가 그리는 걸러진 목록이 아니라 디스크의 원본을
센다(재귀 삭제는 걸러진 항목도 지운다), 셀 수 없으면 `childCount`가 **없다**(`0`이 아니다 —
읽지 못한 폴더를 "비었다"로 보고하면 파괴적인 동작이 무해해 보인다).

`capabilities`는 두 가지다. `canModify`(작업공간 신뢰 여부)는 이동·복사·이름·삭제·생성을
비활성화하고, `executable`은 "기본 앱으로 열기"만 비활성화한다. 둘 다 **사유를 함께**
싣는다 — 비활성 항목에 이유가 없으면 사용자는 앱이 고장 났다고 읽는다.

비활성은 `disabled`가 아니라 `aria-disabled`다. 사유를 읽을 수 있어야 하므로 포커스를
남기고, 그래서 클릭을 막는 것은 브라우저가 아니라 `ContextMenu`의 핸들러 가드다.

메뉴는 Electron `Menu.popup()`이 아니라 렌더러가 그린다(`components/ContextMenu.tsx`).
이 메뉴에는 보안이 걸린 판정이 있고, 네이티브 팝업은 E2E로만 확인할 수 있어 "아무 테스트도
닿지 않는 경로"를 새로 만들게 된다. 대가로 포커스·Escape·바깥 클릭·스크롤 닫기·가장자리
뒤집기를 직접 처리한다. `FocusTrap`은 쓰지 않는다 — 그것은 **첫 번째** 포커스 가능 요소로
가는데 이 메뉴는 첫 번째 **활성** 항목으로 가야 하고, 부모 effect가 자식 effect보다 나중에
실행되므로 자식에서 고쳐도 매번 되돌려진다.

### Home 탭과 대화 소유권 (GUI_Plan 48)

셸 탭은 **Home · Code · (Cowork)**다. Home은 Code로 넘겨주는 시작 화면이 아니라 같은
에이전트를 대화 중심으로 쓰는 방이며, 두 방은 **하나의 대화**를 본다.

```text
AppProvider
  └─ EventReducerProvider              ← 정규화된 이벤트 저장소 (기존)
      └─ AgentConversationProvider     ← 신설, renderer당 1개
          ├─ useEventReplay 구독 1회 + delta frame batching
          ├─ activeRunId · visibleRunIds · userMessageByRun · outbox · sending
          ├─ send(surface) / steer / cancel / retry / startNewConversation / resumeSession
          ├─ AgentChat (Code)  ─ RunTimeline + Composer(surface="code")
          └─ HomeChat  (Home)  ─ RunTimeline + Composer(surface="home")
```

provider가 하나여야 하는 이유는 취향이 아니라 결함 네 가지다. 구독이 둘이면 같은
`run.output.delta`가 공유 reducer에 두 번 들어가 답변 글자가 겹치고, `sending`이 둘이면 한
작업공간에 런이 둘 생겨 같은 `latest.json`을 쓰며, 승인 응답 상태가 지역이면 한 방에서 답한
요청의 버튼이 다른 방에 살아 있고, 작업공간 전환에 `RESET`이 두 번 나간다.

`RunTimeline`은 실행의 **결말**도 그린다(2026-08-23, 7회차 평가 W-1). 항목 조립
switch가 `run.failed`는 오류 카드로, `run.cancelled`는 `.run-cancelled` 알림 줄로,
`run.completed`는 텍스트 flush만으로 처리한다. 전에는 `run.cancelled`에 case가 없어
`default: break`로 버려졌고, 그래서 사용자가 중단한 실행이 끝까지 돌아간 실행과
화면에서 구별되지 않았다 — 마지막에 남는 것은 `RunResultCard`의 "파일 변경 없이
완료"뿐이었다. 값은 이미 있었다(`AgentConversationProvider`가 같은 이벤트로
`lastOutcome`을 `"cancelled"`로 둔다); 쓰는 자리가 없었을 뿐이다.

중단은 오류가 아니므로 `ErrorCard`를 쓰지 않고 `role="status"`로 그린다 —
사용자가 스스로 한 일이다. `RunResultCard`는 그대로 두었다: 그 카드는 "무엇이
바뀌었나"만 말하고 결말을 말하지 않는 것이 설계다. 회귀는
`desktop/test/component/run-timeline-cancelled.test.tsx`(5건)가 잠근다.

view가 갖는 것은 입력 초안·스크롤 위치·도구 카드 펼침뿐이다. outbox는 아니다 — 전송 중인
메시지는 하나의 사실이고 두 방이 같게 보고해야 한다.

| 표면 차이 | Code | Home |
| --- | --- | --- |
| 실행 모드 | run · plan · edit · multi-edit | **run · plan만** (편집기가 없어 diff를 확인할 곳이 없다). wire 값은 동일 |
| 편집기 첨부 후보 | 열린 파일/선택 영역 칩 | 없음 (숨은 Code 편집기 상태를 자동 첨부하지 않는다) |
| 창 이벤트 수신 | 활성일 때만 | 활성일 때만 |
| 그 외 | 동일 | 동일 — 비밀값 스캔, 원격 표시, 토큰 게이지, 명시적 `@file:`, 슬래시 명령, steering |

`active` prop이 리스너 **등록**을 막는 이유: 탐색기의 "대화 컨텍스트에 추가"는 창
이벤트라 마운트된 모든 Composer가 받는다. 두 방이 각자 초안을 들고 있으므로 게이트가 없으면
숨은 방에 유령 텍스트가 쌓인다. 조건을 핸들러 안이 아니라 등록에 두는 것은, 핸들러 안의
조건은 지워져도 티가 나지 않기 때문이다.

접근 가능한 이름도 갈라진다. 두 입력창이 동시에 마운트되므로 이름이 같으면 스크린 리더
사용자에게 "메시지" 두 개가 남는다. Code는 기존 이름을 유지하고(그 이름으로 접근하는 것들이
그대로 동작한다) Home은 "Home 대화 메시지"다.

### 에이전트 행동 계약 — surface

`code.startRun`에 optional `surface: "code" | "home"`이 붙어 runtime까지 전달되고,
`ConversationRuntime.buildToolUseSystemPrompt(surface)`가 그 턴의 계약을 만든다. **미지정은
`code`**이며 CLI·VSIX·Code 탭의 프롬프트는 한 글자도 바뀌지 않는다.

같은 런타임만 호출해서는 Home이 챗봇이 되지 않는다는 것이 이 절의 근거다. 공통 프롬프트가
모델을 "local coding agent"로 규정하므로, 화면만 바꾸면 일반 질문도 코딩 작업으로 읽힌다.
Home 계약의 요지: 필요 없으면 도구를 부르지 않는다, 이 기계의 사실은 추측하지 않고 관찰한다,
폴더 분석은 정보량 높은 파일부터, 읽기 요청을 쓰기로 확대하지 않는다, 끝나면 무엇을 했고
무엇으로 확인했는지 말한다. 정직성 규칙(관찰 후 답변, 등록된 도구를 없다고 하지 않기, 하지
않은 일을 했다고 하지 않기)은 **두 계약이 공유한다** — 말투가 부드러운 방이 규칙이 약한 방이
되어서는 안 된다.

marker 교체는 새 메커니즘이 아니다. `ConversationRuntime`은 이미 매 턴 marker 3종을 제거한
뒤 현재 모드 것만 넣는다(`:327-333`); surface marker는 그 목록의 항목 하나다.

### 새 대화 — 화면 비우기가 아니라 세션 회전

`conversation: "new"`가 `FileSessionStore.archiveAndStartNew()`를 부른다. 화면만 비우면
에이전트는 `latest.json`의 이전 대화를 그대로 읽으므로, 사용자는 새로 시작했다고 믿고 모델은
옛 문맥을 본다.

쓰기 순서가 안전의 전부다: 활성 파일을 읽고 → 보관본을 쓰고 **다시 읽어 확인**하고 → 그
다음에야 활성 파일을 교체한다. 1·2에서 실패하면 아무것도 덮이기 전에 던지고, 3에서 실패하면
보관본과 원본이 **둘 다** 남는다(중복은 복구 가능, 구멍은 아니다). 사용자 발화가 없는 세션은
보관하지 않는다 — 눌렀다 마음을 바꿀 때마다 빈 대화가 목록에 쌓인다.

staged resume가 회전보다 우선한다. `resumeSession`은 더 최근의 명시적 행위이고, 그 위에
회전하면 사용자가 방금 고른 대화를 보관해 버린다.

### 마지막 대화 자동 재개 — Code 탭 (QA1029 P1, 사용자 결정 2026-10-30)

V-C2(종합 QA 2026-10-17)는 "재시작 뒤 화면은 비어 있고, 빈 화면의 전송은 새 대화" 였다. 2026-10-30 사용자 결정으로
바뀌었다: 앱을 켜거나 작업공간을 열면 **Code 탭**은 그 작업공간의 마지막 대화를 자동으로 다시 연다.
숨은 맥락이 없다는 약속은 그대로다 — 보이는 대화에 이어 가고, 화면이 비었을 때(새 대화 · 대화 없음 · 열기 실패)만 새 대화다.

- **위치:** `AgentConversationProvider` 의 자동 재개 효과. `code.listSessions` 의 첫 항목(`FileSessionStore.history` 는
  최신순이고 읽히지 않는 파일은 건너뛴다 — V-C3)을 `loadResumed` 로 연다. `loadResumed` 는 `resumeSession` 과 같은
  길(`code.resumeSession` → `restoredTranscriptWithCards`, 도구 · 결과 카드 규칙 그대로)이고, 문(`confirmLeaveRun`)만 거치지 않는다.
- **언제:** Code 탭이 보일 때 작업공간마다 한 번(`autoResumedWorkspaceRef`). 첫 화면인 Home 은 빈 상태(인사 · 최근 대화 ·
  예시 프롬프트)를 그대로 보이고 V-C2 규칙(빈 화면 전송 = 새 대화)도 그대로다. 같은 작업공간에서 [새 대화] 로 비운 화면은
  다시 채우지 않는다. 렌더 뒤 비동기라 첫 그림을 막지 않는다.
- **덮지 않기:** 응답을 기다리는 사이 실행 · 다른 대화 열기(재개 순번 `resumeSeqRef` · `resumesInFlightRef`) · 새 대화 ·
  조회 명령 · 작업공간 변경이 있었으면 올리지 않는다(`autoResumeScreenRef`, 작업공간 초기화가 거짓으로 되돌린다).
- **재개 IPC 중:** 에이전트가 그 대화를 올려 두므로(staged resume 는 회전보다 우선) [새 대화] 는 막고(`canStartNewConversation`),
  그 사이 보낸 글은 재개가 끝난 뒤 나간다 — 열렸으면 이어 가고(`conversation` 없음), 못 열었으면 빈 화면 규칙대로다.
- **실패:** 재개가 실패하면(손상 · 삭제) 화면은 빈 채 `conversation.autoResumeFailed` 안내. 목록 조회 실패는 조용히 넘긴다.
- **lease:** 재개는 읽기만 해 lease 를 보지 않는다. 다른 프로세스(죽은 앱의 남은 lease 포함, BUG-008)가 쥔 대화도 보이고,
  보내면 기존 `SESSION_LEASE_BUSY` · `SESSION_BUSY` 안내다.
- **Code 탭 [새 대화] (같은 날 후속 결정):** `AgentChat` 머리 막대의 "+ 새 대화"(`agent-chat__new`). 뜻은 Home 의
  [+ 새 대화] 와 같다(`clearForNewConversation` 공유 — 빈 화면, 다음 전송 `conversation: "new"`, 자동 재개가 다시 채우지 않음).
  실행 중이면 `leaveAndStartNewConversation` 이 `confirmLeaveRun`("중지하고 열기" 와 같은 확인 → 취소 → 끝 사건)을 지난 뒤 비운다.
  자동 재개 요청 중에는 `restoringLastConversation` 으로 꺼지고 title 이 이유(`agentChat.newConversation.restoring`)를 말한다.
- **화면의 대화로 돈다(검토 반영):**
  - `code.startRun` 은 화면의 대화 id 를 `expectedSessionId` 로 싣는다(새 대화 전송 제외). 에이전트는 올려 둔 재개 · 활성 파일이 다르면 그 id 로 다시 읽어(활성 보존 포함) 돌고, 없으면 `SESSION_EXPECTED_MISSING` 이다.
  - `CodeAgentService.resumeSession` 은 작업공간별 순번으로 요청 순서대로만 올린다. 렌더러 `resumeSession` 은 자동 재개가 끝난 뒤 연다.
  - 자동 재개는 이 창에서 작업공간마다 한 번이다(`autoResumedWorkspaceRef` 집합 — A → B → A 는 다시 열지 않는다).
- **시험:** `desktop/test/component/qa1029-p1-auto-resume-last.test.tsx` 15건(자동 재개 12 · 단추 3), `desktop/test/unit/start-run-surface-and-conversation.test.ts` 의 "QA1029 P1 review" 5건.

### 자동 작업 결과 — 근거가 있을 때만 말한다

`run.completed/failed/cancelled`에 optional `changeSummary`가 붙는다. 판정은 순수 모듈
`runChangeSummary.ts`가 한다.

| 근거 | 뜻 | 화면 |
| --- | --- | --- |
| `checkpoint` (엔트리 있음) | undo tracker가 파일별 전/후를 기록 | 추가·수정·삭제 구분, 파일 클릭 시 Code에서 열기 |
| `read-only-tools` (엔트리 0) | tracker가 지켜봤고 아무것도 없었고, **확인하지 못한 효과도 없었다** | "파일 변경 없이 완료" — **안심시켜도 되는 유일한 경우** |
| `checkpoint` + `untracked` | 도구가 받은 경로 중 추적 제외(`undo.excludeGlobs`) 밑에서 실행 전·후 `stat` 지문이 달라진 것 | "되돌리기 대상 아님" 묶음 + `UNTRACKED_PATHS` 안내 |
| `runtime-advisory` | tool 입력에서 모은 목록, bash 변경은 빠진다 | "일부 경로는 누락될 수 있습니다" + 되돌리기 없음 |
| 근거 없음 | tracker도 advisory도 없거나, 엔트리 0 인데 확인하지 못한 효과가 있었다 | **카드를 만들지 않는다** |
| `read-only` + 실행 실패 | 실패했고 아무 파일도 바뀌지 않았다 | **결과 줄을 그리지 않는다** — 오류 카드가 이유와 다음 행동을 이미 말한다(2026-10-02 U-4, 사용자 결정). 취소는 오류 카드가 없으므로 그대로 그린다 |

"확인하지 못한 효과"는 `RunMutationTracker.markUnverified()` 가 센다 — 스캔하지 않는 bash 레인(`node build.js` 같은
`unknown`, `npm install` 같은 `network`), 백그라운드 작업, 경로 없는 변경 도구. 2026-10-02(BUG-101) 전에는 이런
실행이 `out/` 에 파일을 쓰고도 "파일 변경 없이 완료"를 받았다. `read_only` 레인 명령과 작업공간 파일에 닿지 않는
도구(`todo_write`·`sandbox_probe`·`brain_write`·작업 기록 도구 — `ToolExecutor` `NO_WORKSPACE_FILE_EFFECT_TOOLS`)는 세지
않는다. 반대로 `git branch` 처럼 해가 없지만 분류기가 `unknown` 으로 보는 명령은 센다 — 그 실행은 안심 카드 대신 카드가
없다. 분류기를 넓히면 권한 판단(자동 승인)까지 바뀌므로 이번에는 손대지 않았다.

마지막 줄이 이 기능의 핵심이다. tracker 없이 "변경 없음"이라고 말하면 셸 명령이 무엇을 썼는지
모르는 채 안심시키는 것이고, 카드가 없는 편이 정직하다. 경로 상한(20)은 producer가 적용하고
누락 수를 함께 싣는다 — renderer가 배열을 자르면 "20개"와 "300개 중 20개"를 구분할 수 없다.

영속 실행 로그에는 개수·checkpoint 유무·warning code만 남고 경로는 싣지 않는다(§10).

### 대화와 interactive request

`code.startRun`은 session을 복구하거나 새 session을 만들고, `createRuntimeEnvironment()`에 `DesktopInteractiveBridge`를 전달한다. runtime의 permission/question 요청은 `run.approval.requested`/`run.question.requested` event가 된다. renderer 응답은 `approvalId`, `runId`, `actionDigest`를 다시 검증한 뒤 동일 bridge에만 전달된다. 5분 timeout, cancel, run 종료는 pending promise를 정리한다.

작업공간당 런은 하나다(`RUN_ALREADY_ACTIVE`). 검사는 두 겹이다: `startCodeRun` 이 `await` 없이
`startingWorkspaces` 에 작업공간을 **예약**하고(`finally` 에서 해제), 본문은 이미 등록된
`activeRuns` 를 본다. 예약이 없던 때는 본문의 검사와 `activeRuns` 등록 사이에 스킬 목록·세션 로드
`await` 가 있어, 같은 순간에 보낸 두 요청이 모두 통과해 둘 다 `run.started` 를 받았다(2026-09-27 실측).

`run.transmission.preview`에는 provider/model/전송 개요가 포함되지만 context reference는 현재 preview용이다. 실제 runtime prompt에 context file 내용을 주입하는 기능은 아직 구현되지 않았다.

## Cowork 도메인 흐름

### Project → Task → Artifact → Revision → Proposal

`CoworkStore`는 workspace의 `.connect-code/cowork/` 아래에 project index와 project root를 관리한다. 색인은 main 과 agent 두 프로세스가 각자 열므로 **색인의 읽고-고쳐-쓰기는 전부 `mutateIndex` 한 곳에서 `index.json.lock` 을 쥐고** 한다(`addToIndex`·`setArchived`·`deleteProject`). 종전에는 잠금이 없어 동시 쓰기가 서로를 덮었고, 실측으로 프로세스 4개일 때 120개 중 22개가 목록에서 사라졌다(2026-09-25). `init()` 의 첫 빈 색인 쓰기도 같은 잠금 안에서 없음을 다시 확인한 뒤에 한다(2026-11-06). `CoworkOrchestrator`와 repository는 다음 불변식을 지킨다.

- Task는 Artifact를 링크하고, Artifact는 canonical HEAD와 immutable revision을 갖는다.
- AI proposal revision은 canonical HEAD를 전진시키지 않는다.
- apply는 proposal의 base revision과 현재 HEAD가 일치할 때만 canonical revision을 만든다.
- reject는 review 상태를 종료하지만 artifact canonical content를 수정하지 않는다.
- archive와 permanent delete는 서로 다른 요청이며, permanent delete는 project name confirmation이 필요하다.

`cowork.openProject`는 persisted proposal의 operation/candidate metadata도 재구성하여 renderer reload 또는 탭 전환 후 review queue가 사라지지 않게 한다.

### 문서

Markdown/TXT/HTML import는 opaque file handle을 main에서 한 번 소비한 뒤 utility process로 전달한다. HTML/Markdown sanitizer와 importer가 `CoworkDocumentV1`을 만들고, 결과는 task-owned document artifact의 revision으로 저장된다.

전용 document AI 요청은 Cowork system prompt와 domain-tools-only profile을 사용한다. 모델은 `cowork_document_create_proposal`을 한 번 호출해야 하며, proposal은 사용자의 apply 전까지 canonical document를 바꾸지 않는다. 현재 renderer 편집은 revision-safe textarea 기반이며 TipTap/선택 단위 proposal UX는 후속 작업이다.

### 이미지와 원격 전송 동의

`cowork.startImageJob`은 generate/edit/analyze에 따라 `OpenAICompatImageProvider`를 사용한다. 다음 순서가 강제된다.

1. capability와 source asset 존재를 확인한다.
2. job 상태를 `awaiting-remote-consent`로 바꾸고 `cowork_image_remote_provider` approval을 보낸다.
3. 사용자가 digest-bound approval card에서 이번 요청을 허용할 때만 prompt 또는 source image bytes를 configured provider에 보낸다.
4. base64 응답만 accept한다. provider URL-only 응답은 SSRF/download 경계가 별도로 설계되기 전까지 거부한다.
5. generated candidate는 immutable asset으로 ingest되고 image proposal revision으로 저장된다.
6. apply 시 proposal review를 거쳐 canvas revision을 만든다.

cancel task/job은 AbortController와 pending approval bridge를 모두 취소한다. `allowAlways` UI decision은 아직 TrustStore에 영속되지 않으므로 현재 구현에서는 allow-once와 같은 일회성 동작이다.

### 캔버스 편집 표면 (`desktop/src/renderer/tabs/cowork/editor/`)

| 파일 | 책임 |
| --- | --- |
| `CanvasEditor.tsx` | 생명주기와 사용자 동작만. Fabric 인스턴스, dirty 추적, autosave, 뷰포트, 도형·필터 핸들러 |
| `canvasMapper.ts` | `ImageCanvasDocumentV1` ↔ Fabric 장면 JSON 양방향. DOM 없이 시험 가능 |
| `canvasView.ts` | 줌·팬 산술 (순수). **저장 경로가 읽지 않는다** |
| `canvasFilters.ts` | `ImageFilter[]` → 4×5 색 행렬 (순수) |
| `layerModel.ts` | Fabric 오브젝트 목록 → 패널 행 (순수). **위가 먼저** |

세 가지 규약이 이 폴더를 지탱한다.

1. **뷰포트는 문서가 아니다.** 줌·팬은 dirty를 만들지 않고 저장되지 않는다. 캔버스가
   `object:modified`에 dirty가 되므로, 뷰포트 대신 오브젝트를 움직인 팬은 화면상 똑같아
   보이면서 모든 레이어의 transform을 다시 쓴다.
2. **문서가 기록이고 Fabric은 렌더링이다.** 필터 스택은 `imageFilters` 커스텀 prop으로 원형
   그대로 실려 다니고, Fabric의 `filters`는 거기서 **파생**된다. 저장은 앞의 것만 읽으므로 둘이
   따로 작성될 수 없다. 색 행렬을 쓰는 이유는 Fabric의 밝기가 가산, CSS `brightness()`가
   승산이어서다 — 자명한 배선은 미리보기와 내보낸 파일을 어긋나게 만든다.
3. **도형은 `bounds`에 크기, `transform`에 위치를 담는다.** 합성기가 행렬을 적용한 *다음*
   `bounds`에 그리므로 위치를 양쪽에 담으면 두 번 밀리고, `bounds`에만 담으면 회전 중심이
   캔버스 원점이 된다. 선은 `points`가 자기 bbox 기준이며, 왕복이 보존하는 것은 표현이 아니라
   **절대 위치**다.

4. **레이어 목록은 파생 상태다.** Fabric 배열이 살아 있는 z-순서이고 오브젝트가 살아 있는
   visible/locked/opacity를 들고 있다. 패널이 직접 고치는 사본을 따로 두면 둘이 어긋난다.
   그래서 행은 `selection:*`와 `object:*` 양쪽에서 다시 계산되고, 잠금 가드는 **행이 아니라
   오브젝트에** 묻는다 — 행은 렌더 시점의 사진이라 낡을 수 있다.

**마스크는 여기 없고, UI 문제도 아니다.** `maskAssetId`는 쓰는 곳·그리는 곳·미리보는 곳
세 고리가 모두 비어 있다(09 §370). 렌더 고리가 먼저 필요하고, Fabric의 `clipPath`는 벡터
클리핑이라 알파 마스크 미리보기는 오프스크린 합성으로 파생 비트맵을 만드는 별도 설계가 있어야
한다.

jsdom에서 Fabric 포인터 제스처를 실행할 수 없다는 제약이 UI 형태를 두 곳에서 결정했다 —
자르기는 드래그 상자가 아니라 백분율 입력이고, 도형은 드래그가 아니라 고정 위치에 놓인다.
크기 조절과 이동은 그 뒤 Fabric의 기존 핸들이 맡는다.

## Asset preview, export, PDF

### Asset containment

`CoworkAssetStore`와 `AssetUrlRegistry`는 persisted index를 신뢰하지 않는다.

- `validateAsset()`은 canonical `original/`, `derived/`, `thumbnails/` bucket 아래의 POSIX relative path만 받는다.
- read/preview 전에 `lstat`, `realpath`, root containment, regular-file 여부를 검사한다.
- asset bytes는 index의 byte length와 SHA-256이 일치해야 한다.
- `AssetUrlRegistry` capability는 window-bound, TTL-bound token이며 protocol read마다 containment와 checksum을 다시 검사한다. file replacement, symlink/junction escape, stale token은 404로 무효화된다.
- `ProtocolService`는 경로가 아니라 verified bytes만 `connect-asset://` response로 반환한다.

### Export

형식 목록의 단일 출처는 `src/cowork/business/exportCapabilities.ts`다.

- `EXPORT_FORMATS_BY_KIND`: document는 `md`/`html`/`pdf`/`docx`, image는 `png`/`jpeg`/`webp`. `ArtifactPanel`의 버튼과 agent의 형식 검사가 같은 상수를 읽으므로 renderer가 렌더러 없는 형식을 제시할 수 없다.
- `AGENT_RENDERED_EXPORT_FORMATS`: agent utility process의 `CoworkExportService`가 처리한다(`markdownExportRenderer`, `htmlExportRenderer`, `docxExportRenderer`, `pngExportRenderer`, `jpegExportRenderer`, `webpExportRenderer`).
- `HOST_RENDERED_EXPORT_FORMATS`: `pdf` 하나. BrowserWindow가 필요하므로 main 소유다.

`exportCoworkArtifact()`는 형식이 agent tier에 속하는지, 그리고 해당 artifact kind가 그 형식을 지원하는지 둘 다 확인한다(`EXPORT_FORMAT_REQUIRES_HOST_RENDERER`, `EXPORT_FORMAT_NOT_SUPPORTED_FOR_ARTIFACT`).

`docxExportRenderer`는 `docx` 패키지를 동적 import하여 문단·제목·목록(체크박스 포함)·인용·코드 블록·수평선·표·이미지·페이지 나눔을 매핑하고, 표현할 수 없는 opaque 노드는 삭제하지 않고 placeholder 문단으로 남긴다.

PDF는 main-owned hidden sandbox BrowserWindow로 라우팅한다. network navigation을 막고, asset을 data URL로 inline하고, 한국어 `@font-face`를 주입한 뒤 `document.fonts.ready`를 기다리고 `printToPDF()`를 실행한다. 폰트 소스는 `assets/fonts/`에 동봉된 파일(data URI로 임베드)이 우선이고, 없으면 Windows 기본 face의 `local()` 목록으로 대체한다. save dialog destination은 opaque handle이며 overwrite policy는 `fail`이다.

clean VM에서의 실제 PDF 출력 검증은 아직 남아 있다.

## 2026-08-01 gap closure

`gui_replace/05` 재대조에서 발견된 실행 경로 누락을 보완했다. `DesktopAgentRuntime`
은 desktop host에서 LSP를 강제로 비활성화하고, `.gitignore` 및 workspace 설정을
동일한 `WorkspaceFilter`로 Code Explorer/list/search에 적용한다. Explorer의 생성·이름
변경·삭제는 모두 main IPC schema를 거치며 trusted workspace, workspace containment,
삭제 확인 및 비어 있지 않은 디렉터리의 recursive 명시를 검사한다.

Code 파일 read 응답은 `byteSize`를 포함하고 `EditorArea`가
`editorLargeFileThresholdKb`를 byte 기준 read-only Monaco로 적용한다. crash stash UI는
마지막 `savedAt`을 표시하고 사용하지 않는 `updateActive` 경로를 제거했다.

Cowork 수동 revision은 IPC 단계의 canonical document/canvas validator와 agent 단계의
artifact-kind validator를 모두 통과해야 하며, content에서 재계산한 asset ID가 실제
asset store에 존재하는지 확인한다. Artifact preview는 detail의 asset URL registry를
문서/캔버스 편집기에 전달한다. 문서 링크는 `http`/`https`/`mailto`만 저장·미리보기
단계에서 허용하고 HTML sanitization은 Cowork parse5 allowlist와 공유한다.

Project Memory는 `ProjectMemoryStore`에 프로젝트별로 저장되며 기본 off이다. 후보는
UI에서 추가하고 승인/거부 검토를 거친 뒤 승인된 항목만 Code와 Cowork prompt 조립
지점에서 최대 4KB까지 주입된다. `get/setEnabled/propose/decide`는
`methods → schemas → IpcRouter → preload → CoworkContext → CoworkTopBar`의 6계층을
완주한다.

검증 위치: `desktop/test/unit/project-memory.test.ts`,
`desktop/test/unit/workspace-filters.test.ts`, `desktop/test/unit/document-link-safety.test.ts`,
`desktop/test/unit/desktop-agent-runtime.test.ts`, `desktop/test/unit/relocate-entry.test.ts`,
`desktop/test/contract/ipc-wiring-contract.test.ts`.

## autopilot 대시보드 (P3-17)

워크플로 진행 상황은 다섯 고리를 지난다.

```text
workflow-update (코어) → ApplicationEvent → IpcEventType → 에이전트 emit
  → reducer case → WorkflowRow
```

2026-08-12까지 이어져 있던 것은 **첫 고리뿐**이었다. 워크플로 맵을 쓰는 유일한 경로가
작업공간을 열 때 한 번 도는 `RESTORE_WORKFLOWS`였으므로 패널은 부팅 시점의 사진이었고,
코어가 단계마다 보내던 `stages[]`는 IPC 경계에서 사라졌다.

규칙 셋.

1. **진행률은 완료/전체다.** 현재 단계는 세지 않는다 — 실행 중인데 "3 / 3"은 끝났다는
   뜻으로 읽히고, 사용자는 지켜보려고 연 화면에서 눈을 뗀다. 산술은 `autopilotDashboard.ts`
   (순수)에 있다. **JSX 안의 산술은 아무도 검사하지 않는 산술이다.**
2. **워크플로가 계획·목표를 소유한다.** 이음쇠는 `runId`. 워크플로 없는 실행(단독
   `/plan-execute`)은 평면 목록에 남긴다 — 숨기면 패널이 누락으로 거짓말을 한다.
3. **라이브 갱신은 복원본을 지우지 않는다.** 복원된 카드가 든 `evidence`를 라이브 이벤트는
   보내지 않으므로, 교체가 아니라 병합이어야 한다.

> `ipc/events.ts`의 `IpcEventType` union 안 주석에는 세미콜론을 쓰지 않는다.
> `ipc-event-contract.test.ts`가 선언을 첫 세미콜론까지 읽으므로 목록이 잘린다(크게
> 실패하는 방향이라 안전하지만 제약은 실재한다).

## `User data/` 배치

| 위치 | 내용 |
| --- | --- |
| `desktop-settings.json` | 사용자 스코프 설정 |
| `secrets.bin.json` | safeStorage로 암호화된 비밀값 |
| `logs/` | `Logger` (10MB 회전) |
| `recovery/` | **무언가 잘못돼서 보관한 것들** — 안전 모드 상태·부팅 마커, 마이그레이션/초기화 직전 사본, 파싱되지 않은 설정 파일의 원본 |

경로와 격리 파일 이름은 `userDataLayout.ts` 한 곳에서 정한다. `recovery/`가 한 폴더인 이유는
"설정이 깨졌을 때 앱이 뭘 남겼나"를 찾는 사람이 열어 볼 곳이 하나여야 하기 때문이다 —
예전에는 userData 루트에 흩어져 있어 사용자가 지워도 되는 파일과 구분할 수 없었다.

**`cache/`는 없다.** userData 수준에서 캐시를 쓰는 코드가 없고(썸네일은 프로젝트 루트,
`ModelListCache`는 메모리 전용) Electron이 이미 `app.getPath("cache")`를 제공한다. 빈 디렉터리는
규약이 아니라 비계다.

손상된 설정 파일은 **읽는 시점에** 원본 바이트가 격리된다. 손상이 발견되는 지점이 거기뿐이고,
그다음 쓰기가 원본을 지우기 때문이다. 격리 실패는 로그로만 남기고 부팅을 막지 않는다.

## 운영 기능 (safe mode / 지원 번들 / 업데이트)

| 기능 | 파일 | 동작 |
| --- | --- | --- |
| Safe mode | `desktop/src/main/SafeModeService.ts` | userData의 boot marker로 "ready에 도달하지 못한 실행"을 세고, 2회 연속이면 다음 실행을 제한 모드로 부팅한다. `--safe-mode`, agent crash loop, renderer 시작 실패도 진입 조건이다. 활성 시 agent utility process를 spawn하지 않고 renderer는 마지막 workspace를 자동으로 열지 않는다. 해제는 다음 실행에만 적용된다. |
| Agent crash recovery | `desktop/src/main/AgentProcessSupervisor.ts` | exit 시 in-flight 요청을 `WORKER_CRASHED`로 거절하고 지수 backoff(500ms×2^n)로 재시작한다. crash window(기본 60초) 안에서 재시작이 예산(기본 3회)을 넘기면 respawn을 멈추고 `crash-loop` 상태와 `onCrashLoop`을 보고한다. |
| Renderer recovery | `desktop/src/main/main.ts` | `render-process-gone`이 crash/oom이면 1회 reload, 그 외 사유는 safe mode 진입. |
| 지원 번들 | `desktop/src/main/SupportBundleService.ts` | 고정 수집 목록(diagnostics/settings allowlist/environment/log tail) → secret·절대 경로 마스킹 → 독립 2차 스캔 → entry별 SHA-256 manifest → 의존성 없는 deflate zip writer. 자동 업로드 없음. `app.previewSupportBundle` 후에만 `app.createSupportBundle`이 native save dialog를 연다. |
| 업데이트 | `desktop/src/main/UpdateService.ts` | 채널별(`internal`/`beta`/`stable`) feed 격리, dirty state에서 설치 보류(`deferred-dirty`), 직전 버전을 rollback 대상으로 기록. rollback은 채널 포인터 조정이며 사용자 데이터를 지우지 않는다. `autoUpdater`는 lazy import이므로 unpackaged 실행은 `unsupported`. |
| 진단 | `IpcRouter.buildDiagnostics()` | 버전·프로세스 health·safe mode·update·provider 프로필 형태·저장소 바이트를 반환한다. endpoint는 포함하지 않는다. **(GUI_Plan 46 D-17)** `executionLog` 필드를 추가로 싣는다 — 자세한 내용은 아래 "실행 로그 상태" 참조. **(2026-08-09)** `logLocations`로 기능별 로그 폴더 경로를 싣되, **홈 디렉터리는 `~`로 축약해서 보낸다** — §10의 "스크린샷에 계정명이 남지 않는다"를 지키면서 "어느 폴더를 열어야 하나"에 답하기 위해서다. 축약은 렌더러가 아니라 main에서 하므로 페이로드 자체에 계정명이 없다. |
| 로깅 | `desktop/src/main/Logger.ts` | secret 마스킹 + 절대 경로 축약 + 10MB 회전. `directory`는 지원 번들의 로그 소스다. |

### 실행 로그 상태 (GUI_Plan 46 §30.1, D-17)

실행 로그의 모든 쓰기 경로는 자기 실패를 삼킨다 — 디스크가 가득 차도 런은 실패하지 않는다.
그것은 옳지만, 그 결과 사용자는 **"로그가 꺼져 있다"와 "로그가 실패하고 있다"를 구분할 수
없었다**. 로그를 찾으러 간 바로 그 순간에. 진단 카드의 "실행 로그" 줄이 그 차이를 보이는
유일한 자리다.

값이 흐르는 길:

```text
agent 프로세스              main                        renderer
executionLogRuntimeHealth()
  → getHealthSnapshot()
  → agent.heartbeat (10초)  → normaliseExecutionLogHealth()
                              → getExecutionLogHealth()
                              → buildDiagnostics().executionLog
                                                          → DiagnosticsModal
```

- **새 IPC 채널을 만들지 않았다.** 카운터는 agent 프로세스 안에만 있고 store는 런마다
  사라지므로 main이 물어볼 수 있는 시점에는 이미 없다 — 주기적으로 밀어 주는 쪽이 맞다.
  renderer 계약은 `app.getDiagnostics` 하나로 유지된다.
- **main은 agent가 보낸 값을 다시 정규화한다.** 프로세스 경계를 넘어온 값이고, 통과하면
  renderer와 지원 번들로 나간다. `lastErrorCode`는 `^[A-Z][A-Z0-9_]{2,31}$`만 통과하므로
  원문 메시지가 어쩌다 그 필드에 들어와도 화면에 닿지 않는다. 카운터는 음수·NaN·문자열을
  0으로 접는다.
- **프로세스를 넘어 누적하지 않는다.** agent가 교체되면 카운터도 0에서 다시 시작하므로
  spawn 시 캐시를 비운다. 이어 붙이면 그것은 지어낸 값이 된다.
- **`undefined`는 "아직 heartbeat 없음"이며 "꺼짐"이 아니다.** 카드가 세 상태를 다르게
  말한다: 상태 확인 중 / 꺼짐(기존 파일은 유지) / 켜짐(상세도·런 수·기록 수).
  실패·누락 건수는 0이 아닐 때만, 그러나 반드시 보인다.

### 작업 폴더가 정할 수 없는 설정 (GUI_Plan 46 G9 / §34)

`DesktopSettingsRepository.readEffective(workspaceRoot)`는 원래 `{ ...user, ...workspace }`
한 줄이었고 **스코프 개념이 없었다.** 그래서 저장소를 신뢰하는 순간 그 저장소의
`.connect-code/settings.json`이 이 기계의 실행 로그를 끌 수 있었다 — 사용자 설정 화면은 여전히
"켜짐"이라 로그를 찾으러 간 순간에야 알게 된다. "에이전트를 돌리도록 신뢰한다"와 "내 감사 기록을
끄도록 허용한다"는 다른 승인이다.

```text
workspace layer ──▶ partitionWorkspaceSettings()
                      ├── allowed  ──▶ { ...user, ...allowed }   (readEffective)
                      └── ignored  ──▶ ignoredWorkspaceKeys()
                                         └─▶ buildDiagnostics().ignoredWorkspaceSettings
                                               └─▶ 진단 카드 (이름만)
```

- **막는 것은 로깅 5키**(`WORKSPACE_BLOCKED_LOGGING_KEYS`, `src/config/schema.ts`).
  `enabled` 하나만으로는 부족하다 — `retentionDays: 1`이나 `maxEntryBytes: 200`으로 사실상
  같은 효과(기록을 무의미하게 만들기)를 낼 수 있어 **그룹 단위**여야 한다.
- **user 스코프 키 전부로 넓히지 않았다.** `permissions.defaultMode`처럼 워크스페이스가 **더
  엄격하게** 만드는 것이 정당한 키도 같은 함수를 지난다. 그 재검토는 별개의 결정이다.
- **병합 전에 나눈다.** 합친 뒤에 지우면 어떤 값이 어느 레이어에서 왔는지 알 수 없어 사용자가
  직접 정한 값까지 지운다.
- **조용히 버리지 않는다.** 무시한 키 **이름**을 진단 카드가 보인다 — 값도, 어느 워크스페이스
  인지도, 경로도 아니다. 비어 있으면 줄 자체를 만들지 않는다. 그리고 워크스페이스 값을 user
  파일로 **자동 승격하지 않는다**: 저장소가 사용자 설정을 바꾸는 경로를 새로 만드는 것이라
  원래 문제보다 나쁘다.
- VSIX 쪽은 `package.json` contributes의 같은 5키에 `"scope": "machine"`으로 선언한다.
  VS Code가 스스로 workspace 값을 거부하므로 코드가 없다.
- **모델 연결도 저장소가 정하지 못한다**(2026-09-27). `profiles` 는 무시하고
  (`WORKSPACE_USER_ONLY_CONNECTION_KEYS`), `activeProfileId` 는 **사용자가 이미 가진 프로필**
  (사용자 파일의 `profiles`, 없으면 `DEFAULT_PROFILES`) 중 하나를 가리킬 때만 받는다. 종전에는
  신뢰한 저장소가 자기 주소로 된 프로필을 정의하고 활성으로 만들 수 있었고, `defaultSecretRef` 가
  `apiKeyRef` 없는 프로필에 엔진별 기본 키를 붙이므로 사용자의 저장된 API 키가 그 주소로 가는
  요청에 실렸다. 사용자의 프로필 중에서 고르는 것은 저장소의 정당한 선택이라 그대로 둔다.

## Code multi-edit apply / discard

`code.applyMultiEdit`은 `MultiEditStore`(`.connect-code/multi-edit.json`)에서 plan을 찾고, `mergePlan`이 ready이며 conflict가 없는 `completed`/`accepted` task만 고른다(`staged`는 AI worker가 실행되지 않았으므로 병합 후보가 아니다). 선택된 task를 `ParallelAgentTaskStore`(`.connect-code/agents.json`)의 agent branch로 해석해 공용 `applyAgentBranchMerges()`에 넘긴다. 즉 shell 도구 `apply_agent_merge`와 동일한 안전 게이트(비-git workspace 거부, dirty tree 거부, conflict 시 수동 병합)를 그대로 사용한다.

`code.discardMultiEdit`은 plan을 종료 상태로만 바꾸고 branch/worktree는 지우지 않는다. 사용자 작업물의 비가역 삭제를 renderer 버튼이 트리거할 수 없어야 하기 때문이다.

image proposal apply는 `selectedCandidateAssetId`를 받는다. 해당 proposal의 `candidateAssetIds`에 없는 asset은 `IMAGE_CANDIDATE_NOT_IN_PROPOSAL`로 거부되므로, renderer가 임의의 project asset을 HEAD로 승격시킬 수 없다.

## 검증 위치

| 검증 | 위치 | 확인 내용 |
| --- | --- | --- |
| Desktop runtime flow | `desktop/test/unit/desktop-agent-runtime.test.ts` | Code list/read/CAS/search, untrusted read-only, Project→Task→Artifact→proposal isolation/persistence |
| 정규식 검색 격리 | `desktop/test/unit/search-regex-isolation.test.ts` | 폭발 패턴이 상한 안에 `SEARCH_REGEX_TIMEOUT`, 그동안 이벤트 루프가 돎, 문법 오류 즉시 거부, 정상 정규식 결과 불변 |
| 저장소의 연결 설정 | `desktop/test/unit/workspace-connection-guard.test.ts` | 저장소 `profiles` 무시, 저장소가 정의한 활성 프로필 무시, 사용자 프로필 중 선택은 허용 |
| 작업공간당 런 하나 | `desktop/test/unit/start-run-surface-and-conversation.test.ts` | 등록 뒤의 두 번째 거부, **동시에 보낸 둘 중 하나만** 시작, 다른 작업공간은 동시 가능, 실패한 시작은 예약을 풂 |
| Multi-edit apply/discard | `desktop/test/unit/multi-edit-actions.test.ts` | plan 조회 실패, ready task 없음, 비-git skip, discard 시 branch 보존, untrusted 차단 |
| Safe mode | `desktop/test/unit/safe-mode.test.ts` | startup-failure 카운트, `--safe-mode`, crash-loop 지속, 해제 범위, 제한 목록 |
| 지원 번들 | `desktop/test/unit/support-bundle.test.ts` | secret/경로 마스킹, 2차 스캔, settings allowlist, zip round-trip, manifest 해시 |
| 업데이트 | `desktop/test/unit/update-service.test.ts` | 채널 격리/영속, rollback 대상 기록, dirty-state 보류 |
| Export capability matrix | `test/cowork-export-capabilities.test.ts` | 형식↔renderer 대응, tier 비중첩, kind 교차 거부, DOCX OOXML 출력·취소·이미지 누락 |
| Asset capability | `desktop/test/unit/asset-url-registry.test.ts` | root containment, window revoke, replacement/checksum invalidation |
| Workspace identity | `desktop/test/unit/workspace-service.test.ts` | SHA-256 workspace ID collision 회피 |
| Content security | `desktop/test/security/content-sanitization.security.test.ts` | document content sanitizer |
| Shared asset schema | `test/cowork-data-layer.test.ts` | persisted asset relativePath traversal rejection |
| 설정 파싱 | `desktop/test/unit/ui-settings.test.ts` | 기본값 fallback, 범위 밖 값 거부, IpcRouter 검증기와의 정합 |
| 이미지 메타데이터 제거 | `test/cowork-image-exif.test.ts` | JPEG EXIF/IPTC/COM 제거, ICC 보존, PNG 텍스트 청크 제거, 손상 길이 방어 |
| 릴리스 자산 | `desktop/test/unit/release-assets.test.ts` | stub ICO 거부, 범위 밖 offset 거부, 체크인된 아이콘 유효성, 생성기 출력 |
| 바이너리 하드닝 | `desktop/test/contract/release-contract.test.ts` | `hooks.postPackage` 존재, fuse 옵션 객체 형태, 실행 파일 경로 |

## 설정 적용

`RENDERER_SETTING_KEYS` 허용 목록의 7개 키는 저장만으로 끝나지 않고 각각 소비 지점이 있다. `desktop/src/renderer/state/uiSettings.ts`가 저장 bag의 단일 파서이며, 기본값과 범위는 `IpcRouter.assertRendererSettingUpdate`와 일치해야 한다. `theme`/`locale`은 `AppUiState.settings`를 통해 shell과 `I18nProvider`에, `updateChannel`은 `UpdateService.setChannel`에, `coworkAutosaveInterval`은 `DocumentEditor` debounce에, `coworkMaxAssetSizeMb`와 `removeExifLocation`과 `logPromptContent`는 `__host.settings`를 통해 agent에 도달한다. 키를 추가할 때 지켜야 할 네 단계는 `AGENTS.md` §8.3.3에 있다.

### 화면 배치 프리셋 `layoutPreset` (GUI_Plan 47 §3)

`workbench`(기본) / `focus`. `focus`는 컨텍스트·변경 패널(`CodeTab`)과 파일 뷰어(`App`)를
접는다. 소비 지점은 그 두 곳이고, main이 캐시하는 상태가 아니므로 `applyLiveSetting()`
등록은 없다.

**접는 방법이 규약이다.** `hidden` 속성이며 조건부 렌더가 아니다. 두 패널은 실행 중인 run이
써 넣는 상태(계획 카드·diff 목록·읽고 있던 파일)를 들고 있고, 프리셋은 표시 선택이지 그
상태를 버릴 이유가 아니다(GUI_Plan 31 §2.1). 왼쪽 탐색기는 조건부 렌더를 유지한다 —
돌아올 때 디스크에서 다시 읽으므로 remount로 잃을 것이 없다.

`hidden`만으로는 부족하다. 이 요소들은 `display:flex`를 지정하고 그것이 UA 스타일시트의
`display:none`을 이기므로, `layout.css`의 `[hidden]` 규칙이 함께 있어야 프리셋이 눈에 보이는
일을 한다. 프리셋에서 오른쪽 패널 토글 버튼은 그리지 않는다 — 프리셋이 이미 그 열의 표시를
정하고 있어, 토글은 자기가 낼 수 없는 상태를 보고하게 된다.

전환하는 표면은 셋이다: 설정 화면(일반), 명령 팔레트("레이아웃: 집중 / 작업대"), 상태
표시줄 버튼. **셋 다 설정을 쓴다** — 어느 하나가 로컬 플래그를 들면 같은 값에 출처가 둘이
된다. 설정 화면은 모든 키가 지나는 `SettingsModal`의 범용 핸들러를 쓰고, 지름길 둘은
`state/useLayoutPreset.ts` 하나를 거친다. 둘 다 낙관적으로 `PATCH_SETTINGS`를 먼저 보내고
저장이 거부되면 되돌린다 — 저장되지 않은 값을 화면이 계속 주장하면 다음 실행이 조용히
어긋난다.

상태 표시줄 버튼은 **현재 프리셋을 얼굴에 쓴다.** 패널 두 개가 없어진 이유를 설정 화면까지
가지 않고 볼 수 있어야 하기 때문이다. 얼굴이 상태이고 동작이 그 반대인 버튼은 설명 없이는
모호하므로 `aria-label`이 "누르면 …로 전환합니다"를 함께 싣는다.

### Cowork 표시 전환 `showCoworkTab` (GUI_Plan 48 §3)

기본 **숨김**. 숨기는 것은 표시 게이트뿐이고 `src/cowork/`·IPC 핸들러·설정 범주·스케줄러는
그대로다 — 다시 켜면 끄기 전과 같다.

`scopes: ["user"]`는 쓰기만 막으므로 읽기 경로도 함께 막는다. `readEffective()`가 workspace
레이어를 병합하기 때문에, 저장소의 `.connect-code/settings.json`이 남의 화면에 탭을 되돌릴 수
있었다. `WORKSPACE_USER_ONLY_SHELL_KEYS`가 로깅 그룹과 같은 방식으로 무시하고 **무시한 키
이름을 진단에 알린다**(조용히 버리지 않는다).

가드와 마운트는 `useShellTabs()` 하나가 갖는다.

- 숨은 Cowork에 서 있으면 Home으로 내보낸다. 사이드바·팔레트·단축키 세 곳이 아니라 여기
  한 곳인 이유는, 네 번째 진입점이 생겨도 빠지지 않기 위해서다.
- **한 번 보였던 Cowork는 세션 동안 마운트를 유지한다.** 처음부터 숨겨져 있으면 마운트하지
  않지만(안 보이는 탭의 구독·스토어 로드는 순수 비용), "보였다가 숨김"은 다르다 — 내보내기나
  예약 실행이 진행 중일 수 있고, 언마운트하면 "설정을 바꿨더니 작업이 사라졌다"가 된다.

스케줄러는 main 소유라 탭을 숨겨도 돈다. 그래서 승인 대기를 셸 루트의
`useCoworkBackgroundStatus`가 감시한다 — 탭 안에 있으면 그것이 존재하는 이유인 상황을 볼 수
없다. 이벤트는 재조회 **신호**로만 쓰고 수치는 `listSchedules()`에서 파생한다:
`approvalRequired` 이벤트에는 `scheduleId`뿐이고 승인에 필요한 `executionId`는 schedule
레코드 안에 있으며, 재시작으로 이벤트를 놓쳐도 첫 조회가 복원한다. 조회 실패 시 이전 값을
유지한다 — 0으로 만들면 "확인 못 함"이 "없음"이 된다.

승인 대기는 StatusBar와 **Home 빈 화면 양쪽**에 보인다. 바는 늘 거기 있지만 Home은 사용자가
멈춰 서서 읽는 화면이고, 바에만 있는 알림은 다른 열아홉 개 옆의 작은 것 하나다. Cowork가
보이는 동안에는 두 곳 모두 침묵한다 — 스케줄러 패널이 이미 한 번의 클릭 거리다.

승인 도달 경로는 **저장 성공 후에만** 이동한다. `useCoworkVisibility().setVisible()`이 저장
여부를 반환하고, 실패하면 target도 만들지 않고 탭도 바꾸지 않는다 — 저장되지 않은 탭으로
가면 가드가 즉시 되돌려 아무 일도 안 하는 버튼처럼 보인다. `SchedulerPanel`의 `projectId`는
선택으로 바뀌었다: 승인은 workspace/schedule/execution만 필요하고, 목록도 이미 작업공간
전체다.

## 알려진 제한과 release gate

- connected folder는 manifest metadata만 기록하며 실제 domain tool read scope로 연결되지 않았다.
- Code context attachment, document selection scope, task pause/resume checkpoint가 완결되지 않았다.
- component test는 `@testing-library/react` 미도입으로 0건이고, Playwright E2E는 config과 global-setup만 있고 spec이 0건이다.
- 코드 서명, update feed 실동작, clean-VM qualification이 없다.
- `EnableEmbeddedAsarIntegrityValidation` fuse는 clean VM 설치·업데이트·롤백 검증 전까지 꺼둔다.

해소된 항목: `code.applyMultiEdit`/`code.discardMultiEdit`(29 §2.3), Monaco·TipTap·Fabric editor(28 §P1), 릴리스 아이콘과 Electron Fuses(30 §2.1–2.2), 설정 적용 경로(30 §2.3).

따라서 현재 상태는 전체 게이트가 통과하고 하드닝된 패키지를 만들 수 있는 상태이며, 서명·clean VM 검증이 남아 “Windows 배포 승인” 상태는 아니다.
### 2026-08-01 gap closure follow-up

Workspace switching now clears Code editor buffers, recovery/comparison state, Explorer state, and ignores late A-workspace responses. Cowork artifact editors receive the asset URL registry for image previews. Project Memory remains Cowork-project scoped and disabled by default; only approved entries enter the Cowork provider prompt.

### 2026-08-02 quit boundary and Code layout follow-up

#### 종료 수명주기

`main.ts`의 `will-quit`는 Electron이 비동기 listener를 await하지 않는다는 제약을 반영한다. 첫 이벤트에서 `preventDefault()`를 호출하고 scheduler dispose → native terminal dispose → `AgentProcessSupervisor.stop()` → editor stash clear를 한 번만 실행한다. 모든 단계가 완료되거나 오류가 기록된 뒤 `quitCleanupFinished`를 세우고 `app.quit()`을 다시 호출한다. 두 번째 `will-quit`는 통과하므로 종료 루프가 없다.

`Logger.beginShutdown()`은 이 순서의 첫 단계에서 electron-log console transport를 `false`로 바꾼다. 파일 transport와 10MB 회전은 유지되므로 종료 진단은 남지만, IDE/런처가 stdout/stderr pipe를 먼저 닫은 뒤 늦은 `console.warn`이 `EPIPE`를 던지는 경로는 차단된다. `AgentProcessSupervisor.stop()`은 generation을 먼저 무효화하고 utility process의 `exit`를 최대 1.5초 기다린다. 따라서 deliberate stop은 `WORKER_CRASHED`, crash-loop, renderer 경고로 전파되지 않으며, 실제 generation의 비정상 exit만 기존 backoff 정책을 사용한다.

#### Code 레이아웃과 문서 출력

`CodeTab`은 기존 `EditorArea`, `AgentChat`, `TerminalPanel` 컴포넌트를 그대로 두고 그 사이에 수평 separator만 삽입한다. separator는 pointer capture 드래그와 Arrow/Home/End 키를 모두 지원하고 높이를 `localStorage`의 `connect.code.chat.height`(220–720px)에 저장한다. agent IPC와 timeline reducer에는 새 경로가 없으므로 실행 중인 run/approval의 수명에는 영향을 주지 않는다.

`Composer`의 Code textarea 기본 높이는 이전 3-row 입력 영역의 약 절반(44px)으로 시작한다. 입력을 길게 해야 할 때 Chromium 기본 세로 resize grip을 사용할 수 있으며 실제 높이는 `connect.code.composer.height`에 저장한다. Cowork composer에는 기존 60px 이상 동작을 유지하도록 별도 override를 둔다.

권한 요청(`ApprovalCard`)은 기본 280px, 180–560px 범위의 세로 조절이 가능하고 `connect.code.approval.height`에 저장된다. 응답 IPC 오류는 카드 내부 `role=alert`로 노출된다. ToolCard의 입력/출력 pre도 420px까지 확장·축소할 수 있어 긴 tool call 확인을 화면을 가리지 않고 읽을 수 있다.

EditorArea는 이미 파일 open event마다 독립적인 buffer/tab을 만들고 있었으므로 해당 흐름을 재작성하지 않았다. 이번 보강은 tablist/tabpanel 관계, active tab roving tabindex, Left/Right/Home/End 이동, 전체 경로 tooltip, 독립 close 버튼만 추가한다. 여러 파일을 열면 각 Monaco buffer와 dirty/CAS/recovery 상태는 기존대로 path별로 유지된다.

Code shell 오른쪽의 `ViewerPanel`은 `connect-file-opened`와 `connect-file-previewed`를 함께 구독한다(뒤의 것은 GUI_Plan 47에서 추가 — 탐색기 단일 클릭이 편집기 탭을 열지 않게 되면서 필요해졌다). 이전에는 최신 파일 하나만 보관했다. 이제 `files[]`와 `activePath`를 유지해 여러 read-only 문서를 탭으로 전환·닫을 수 있다. 각 탭은 path별 content snapshot을 사용하고 copy/open-externally는 활성 탭에만 적용되므로 기존 main/preload IPC와 workspace 권한 흐름은 바뀌지 않는다.
# 2026-08-02 runtime stability addendum

Desktop liveness and shutdown ownership are documented in
`explan/21-runtime-stability.md`. The implementation spans the main,
utility-agent, renderer, scheduler, export, and subprocess boundaries:

- supervisor readiness is the explicit `agent.status=ready` protocol event;
  a spawned OS process alone is never considered usable;
- a 10-second agent heartbeat and 30-second supervisor watchdog recycle a
  process that is alive but not servicing IPC;
- scheduled executions have a mapped run ID and cooperative cancel path;
- hidden export windows are destroyed after a deadline/cancel race;
- chat deltas are animation-frame batched to prevent renderer floods from
  freezing input; and
- bootstrap/will-quit each retain bounded, EPIPE-safe cleanup ownership.

## 9회차 자율 사용성 평가 후속 (2026-08-23) — 화면이 말하는 것과 사실

렌더러만 건드린 다섯 건이다. 코어 계약(`deriveChangeSummary`, `RunChangeSummary` IPC 타입,
`publicErrorMessage` 매핑)은 하나도 바뀌지 않았다.

### R9-5 — 실패한 실행에 초록 체크 "완료"가 붙었다

`RunResultCard`의 `read-only` 분기는 "✓ 파일 변경 없이 완료"를 그린다. 그 상태값의 뜻은
**"체크포인트 추적기가 지켜보고 있었고 기록된 변경이 없다"**이지 "다 했다"가 아니다. provider가
응답하지 않아 도구를 한 번도 부르지 못한 실행도 같은 값을 받으므로, 붉은 `RUN_PROVIDER_ERROR`
카드 **바로 밑에** 초록 체크가 붙어 한 화면이 중단과 완료를 함께 말했다(7회차가 넣은 취소 카드
밑에서도 같았다).

- `RunTimeline`의 live 조립부가 그 런의 이벤트 배열에 `run.failed`/`run.cancelled`가 있는지 보고
  `TimelineItem`의 `result`에 `incomplete: boolean`을 싣는다. 결과 카드는 그 런이 한 일을 전부
  그린 **뒤** 붙으므로, 판단에 필요한 이벤트는 이미 손에 있다.
- `RunResultCard`는 `incomplete`일 때 `read-only` 분기만 바꾼다: 아이콘 `✓`→`·`, 클래스
  `run-result--read-only`→기존 `run-result--partial`(새 클래스를 만들지 않아 렌더러 클래스
  게이트 baseline이 움직이지 않는다), 문구 `home.result.readOnlyIncomplete`
  ("끝나지 못했습니다 — 바뀐 파일은 없습니다").
- **바뀐 파일 목록 분기는 손대지 않았다.** 실패해도 그 목록은 여전히 옳다. 사실이 아니게 되는
  것은 아무것도 바뀌지 않았을 때의 "완료"라는 단어뿐이다.

### R9-7 — 같은 컴포넌트 안에서 갈린 번역

`Composer`의 실행 모드 `<select>`는 `surface === "home"`이면 `t("chat.runMode.*")`를, Code
표면이면 `Run`/`Plan`/`Edit`/`Multi-edit`을 **하드코딩**하고 있었다. Home에서 "자동 실행"을 고른
사용자가 Code 탭에서 같은 값을 "Run"으로 다시 만난다. `chat.runMode.edit`/`.multiEdit`을 ko/en에
추가하고 네 옵션 모두 `t()`로 바꿨다(i18n parity 테스트가 두 표를 강제한다).

**(Plan 133) 다섯 번째 옵션 AUTO — Code 표면에만.** Home에는 파일 트리도 편집기도 없고 AUTO는
아무것도 멈춰서 보여 주지 않는 모드라, 무엇이 바뀌었는지 볼 수 없는 방에 두면 결과를 확인할
길이 사라진다(`edit`/`multi-edit`을 Home에서 뺀 것과 같은 근거). 고르면 `chooseMode`가
`useConfirm`으로 파괴적 확인을 띄우고, 거절하면 `setMode`를 부르지 않는다 — 제어 컴포넌트라
`value={mode}`가 이전 값을 그대로 다시 그리므로 VSIX 웹뷰처럼 화면을 손으로 되돌릴 필요가
없다. 모드는 컴포저 상태라 **저장되지 않는다**: 다시 마운트되면 `run`으로 돌아간다.
`.confirm-dialog__body`에 `white-space: pre-line`을 더해 여러 줄 본문이 뭉치지 않게 했다.

**(36회차 QA BUG-B) 작업 배지가 "완료"를 홀로 적지 않는다.** 빈 문서에 지시를 보내고
모델이 도구를 부르지 않은 실행 뒤에도 목록 배지와 `task.json`이 `completed`였다 — 스레드의
정직한 안내는 이력에 묻히고 다음 날 목록을 여는 사용자는 배지만 본다. 상태는 그대로 두고
(그 상태 기계에서 `completed`는 "이번 회차가 끝났다"이고 슬롯·재개 경로가 그 표에 걸려
있다) 매니페스트에 `lastRunChangedArtifact`를 기록해 `TaskSidebar`·`TaskThread` 두 배지가
`완료 · 변경 없음`을 적는다. `undefined`(옛 작업)에는 아무 말도 붙이지 않는다 — 바뀐 것을
"안 바뀌었다"고 말하는 거짓 양성이 더 비싸다.

**(35회차 QA BUG-005) 실행 중 전송 연타 가드.** 실행 중 전송(`onSteer`)에는 첫 화면
전송(`onSend`)에 있던 진행 중 가드가 없어, 세 번 누르면 같은 요청이 **세 번 실행됐다**
(실측: 대기열 3건 → 완료 카드 3개). 판단은 `steeringRef`(ref)가 하고 `useState`는 버튼
비활성화용으로만 함께 둔다 — `useState`만으로 만든 첫 수정은 재빌드한 앱에서 **그대로
3건이 쌓였다**. 연타는 같은 tick 안에서 일어나고 그 tick의 `handleSend` 클로저는 모두
렌더 시점의 `false`를 보기 때문이다. 글을 미리 지우는 방식은 쓰지 않는다 — 수락 전까지
글을 남기는 것은 거절 시 글을 잃지 않기 위한 설계다. 대기열 안내(`steerNotice`)는
`AgentConversationContext`가 실행 종료(completed/failed/cancelled)에도 지운다: 종전에는
`run.started`와 새 전송에서만 지워, 중단한 뒤 대기열이 비었는데도 "5건 대기 중"이 남았다.

`DesktopAgentRuntime`의 `case "error"` 분기는 코어 런타임 오류를 채팅 본문에
`⚠ {publicLine}\n원인: {cause}`로 흘린다. `publicErrorMessage`의 마지막 갈래가
"The requested operation could not be completed."라 한국어 화면 한복판에 영어 한 문장이 남았다.
**코드가 있는 오류는 그 매핑이 그대로 옳으므로 건드리지 않고**, 코드가 없는 경우
(`errorCodeFrom()`이 undefined)에만 "실행 중 오류가 발생했습니다."를 쓴다 — `publicErrorMessage`
자체는 IPC 오류 매핑 계약이고 `desktop/test/unit/error-detail.test.ts`가 문자열을 고정한다.

### R9-8 — 편집기 툴바 드롭다운의 글자가 잘려 있었다

`.editor-area__encoding-action select`가 `height: 24px`인데 폼 기본형
(`tokens.css`의 `input, textarea, select`)이 `padding: var(--s-2) var(--s-3)` = 8px/12px를 준다.
24 − 8 − 8 = **8px 글자 상자**에 11px 글자가 들어가 인코딩·줄바꿈·언어 select 네 개의 글자가
모두 잘려 읽을 수 없었다(실측 computed style로 확인). 높이는 툴바가 의도한 값이므로 두고
`padding-block: 0`만 넣었다 — 가로 패딩은 화살표와 글자 사이 간격이라 유지한다. 이 규칙을 쓰는
select가 그 네 개뿐임을 전수 확인했다.

### R9-9 — 방금 끝난 대화가 "최근 대화"에 없었다

`RecentsList`는 마운트(`load` 의존성 변화)와 ↻ 버튼일 때만 IPC를 부른다. 그래서 화면 한복판에
방금 끝낸 대화가 떠 있는 동안 사이드바는 "최근 대화가 없습니다"였다. `useEventReducer`의
`activeRuns` 크기를 보고 **마지막 활성 런이 끝나는 전이**(`wasActive && !runsActive)에서만
`load()`를 다시 부른다 — 시작에는 부르지 않아 런당 IPC가 한 번만 는다. 경합이 아니라 순서로
안전하다: `DesktopAgentRuntime.executeRuntime`이 `sessionStore.save()`를 `await`한 **뒤**
`run.completed`/`run.failed`/`run.cancelled`를 emit하므로, 이 시점의 디스크에는 그 대화가 이미 있다.

### R9-10 · R9-3b — 이미 아는 사실을 화면에 싣기

- `StatusBar`의 모델 자동 교체 안내가 `status.modelReplaced`에 `{previous}`를 함께 넘긴다.
  이유("이전 모델이 이 endpoint에 없어서")가 `title` 속성에만 있어, 첫 실행부터 상주하는 그 줄이
  옆의 [되돌리기]와 함께 "내가 뭘 바꿨나"로 읽혔다. 상주 자체는 상태 표시이지 토스트가 아니므로
  유지한다.
- `DiagnosticsModal`이 `AppContext`의 `state.provider.connected`(타이틀 바의 "⚠ 연결 끊김"과
  **같은 값**)를 활성 프로필 줄에 덧붙인다. 새 검사도, 새 IPC도 없다 — 연결이 끊긴 것을 앱은
  이미 알고 있었고 진단 화면만 그 사실을 싣지 않았다. `connected === "unknown"`은 "확인 중"으로
  따로 표시한다(검사 전 상태를 실패로 그리지 않는다는 기존 규칙 그대로).

## 조회 슬래시 명령을 앱이 직접 실행한다 (2026-08-23, 9회차 R9-C1)

### 무엇이 문제였나

컴포저는 공유 레지스트리에서 84개 명령을 **엔진의 설명과 함께** 자동완성했고, 고른 명령은
전부 모델에게 평범한 글자로 갔다 — `desktop/`이 레지스트리를 쓰는 곳은 `listSlashCommands()`
하나뿐이었다. 실측(1.5.17): `/version`이 18.1초·도구 4회를 쓰고 **작업 폴더 프로젝트의**
버전을 답했고, 같은 명령을 CLI는 0.7초에 `1.5.18`로 답한다.

### 왜 지금 조회만 잘라냈나

`GUI_Plan/51 §8`이 실행 배선을 범위 밖에 두는 **이유**는 대상이 상태를 바꾸는 명령이라는
것이다 — 세션 전역 명령·플랜 실행·undo는 "각각 데스크톱 UI 계약이 필요하다"(승인 카드,
되돌리기 버튼, 진행 표시). 조회에는 그 계약이 없다. 결과가 텍스트 한 덩어리이기 때문이다.
그래서 이 슬라이스는 §8이 미룬 작업을 앞지르지 않는다.

### 설계 결정 다섯

**(가) 런이 아니라 별도 RPC (`code.runCommand`).** `startCodeRun`을 가로채지 않는다.
가로채면 조회가 런 생명주기(runId · `run.started/completed` · `RUN_ALREADY_ACTIVE` · 세션
회전)에 끼어들고, `/version`이 20분짜리 autopilot과 같은 큐에 선다. 런 경로는 한 줄도
바뀌지 않았다.

**(나) 기본은 거부, 허용은 인자까지 본다** (`readOnlySlashCommands.ts`). 이름만으로 허용하면
`/logs prune`(파일 삭제)과 `/permissions trust`(신뢰 규칙 저장)가 함께 들어온다. 표는
`{이름 → 인자 판정}`이고, 인자 제한이 실제로 필요한 것은 그 둘뿐이다 — 나머지 다섯은
변경 분기가 아예 없다(`/session`은 모르는 서브명령에 오류 문자열을 돌려주고, `/doctor`·
`/help`·`/status`·`/version`은 모르는 인자를 무시한다).

**거부는 모델에게 넘기지 않는다.** 오늘 `/logs prune`은 `bash`를 든 모델에게 도달하고,
"로그 파일을 지워라"는 그 모델이 실행할 법한 지시다. 지원하는 형태를 이름 부르는 편이
안전하다.

**(다) 실행 가능 여부의 단일 출처는 에이전트.** `code.listCommands`가 명령마다
`executable`을 함께 준다. 렌더러는 그것으로 (1) 전송을 라우팅하고 (2) 1.5.17이 넣은 안내
줄을 **실행되지 않는 명령이 목록에 있을 때만** 보인다 — 전부 실행되는 목록(`/ver`)에서 그
문장은 거짓이다. 실행되는 항목에는 "앱이 직접 실행" 표식이 붙는다. 렌더러가 자기 목록을
갖지 않으므로 두 곳이 갈라질 수 없다.

**(라) 조회는 세션 파일을 만들지 않는다.** `loadOrCreate`는 세션이 없으면 **만든다** —
`/status` 한 번이 빈 `latest.json`을 남기는 것은 read-only가 아니다. `load()`를 시도하고
실패하면 `createSessionRecord()`로 메모리에만 만든다. 실측: 조회 3회 뒤에도 파일 없음.

**(마) 타임라인은 기존 순서 기계를 재사용.** 결과는 `visibleRunIds`에 합성 id(`cmd-…`)로
들어가고 `userMessageByRun`·`commandResultByRun`이 그 키를 공유한다. 그 id에는 이벤트가
없으므로 카드 하나만 그려지고, 순서 개념을 새로 만들지 않아도 입력 순서가 유지된다.
`activeRunId`·`isRunning`은 건드리지 않는다 — 조회는 취소 대상이 아니다.

### 실패하면 조용히 원래 경로로

`runQueryCommand`는 `/`로 시작하지 않는 입력에는 IPC를 아예 부르지 않고, `COMMAND_NOT_SUPPORTED`
와 그 밖의 모든 실패에서 `undefined`를 돌려준다. 그러면 기존 `startRun` 경로가 그대로
실행된다 — 옛 에이전트, 목록이 아직 안 온 화면, 신뢰 안 된 작업공간(아래) 어디서도 사용자가
잃는 것이 없다.

신뢰: `code.runCommand`는 `UNTRUSTED_READ_ONLY_METHODS`에 **일부러 넣지 않았다.** 그 목록의
주석이 그은 선("명령을 치는 것은 늘 허용됐고, 실행은 여전히 신뢰가 필요하다")을 따르며,
답의 대부분이 작업공간 상태를 읽는다(`/logs`·`/doctor`·`/session`). 신뢰 안 된 폴더는 결국
기존 신뢰 오류 카드와 [폴더 신뢰] 버튼을 그대로 만난다.

### 실측 (2026-08-23, 죽은 provider로)

```text
/version      1.5초 · "앱이 실행함" 카드 · 1.5.18 · 도구 카드 0    ← 모델을 타지 않았다
/status       version·session·profile·mode·permission 전체
/logs prune   "이 형태는 앱이 실행하지 않습니다" + 지원 형태
/undo list    기존 경로 그대로(모델) → provider 오류 카드
세션 파일      조회 3회 뒤에도 생성되지 않음
안내 줄        /ver(전부 실행 가능) → 없음 · /und(실행 불가) → 있음
```

## `publicErrorMessage`는 이제 한 벌이다 (2026-08-24)

이 문서가 위에서 "IPC 오류 매핑 계약"이라고 부르는 그 함수가 **두 벌** 있었고, 이미 갈라져
있었다.

```text
agentProtocol.ts    VALIDATION_/SETTINGS_ 있음 · FILE_/ASSET_ → "The requested file operation…"
agentRunShared.ts   VALIDATION_ 없음 · FILE_ → "The file operation…"
                    IMAGE_ · PERMISSION_/QUESTION_ · EXPORT_/DEST_EXISTS 있음
```

같은 오류 코드가 **어느 계층이 실패를 직렬화했는지**에 따라 다른 문장으로 나왔고, 한쪽에만
있는 접두사는 다른 쪽에서 일반 문구로 뭉개졌다 — 누구도 의도한 적 없는 구분이다.

합집합을 `agentProtocol.ts`에 두고 `agentRunShared.ts`는 그것을 import해 다시 내보낸다(호출부
경로 불변). 테스트가 고정한 두 문장(일반 fallback · validation)은 그대로 두고, `FILE_`은
`agentProtocol` 쪽 문구를 남겼다. R9-C2가 넣은 렌더러 드리프트 테스트
(`desktop/test/unit/ipc-error-text.test.ts`)는 이제 **한 곳만** 긁으면 되고, 합집합이라
`localizedIpcError`가 덮어야 할 접두사는 오히려 늘었다.

## 사용자 요청 다섯 (2026-08-24)

### 다른 폴더의 대화 — `code.listRecentSessions`

대화는 작업공간 안에 저장되므로 폴더를 바꾸면 이전 폴더의 것이 목록에서 사라진다.

**`forward`가 아니라 `handle`인 것이 이 기능의 설계 전부다.** `IpcRouter.invokeAgent`는
`WorkspaceService.resolve`로 workspaceId를 푸는데 그 맵(`byId`)에는 **지금 열린** 작업공간만
있다. 넓히면 `code.*` 전부가 열지도 않은 폴더에 닿게 되고 `close()`도 의미를 잃는다.

이 핸들러는 최근 목록을 돌며 폴더마다
`supervisor.invoke(…, CodeListSessions, { __host: { workspaceId, workspaceRoot, trusted } })`를
부른다. host는 **최소한**만 싣는다 — 세션 목록에 settings·secret·connected folder는 필요 없고,
열지도 않은 폴더 열 개분의 설정 파일과 API 키를 읽을 이유가 없다. 실패한 폴더(지워졌거나
접근 불가)는 목록에서 빠질 뿐 전체를 실패시키지 않는다. 폴더당 상위 5개.

`RecentsList`는 그것을 **접힌 절**로 그리고 펼칠 때만 읽는다(`history()`가 세션 디렉터리를
통째로 훑기 때문). 항목을 누르면 `AppContext.openWorkspaceById`로 **폴더를 먼저 바꾸고**
그 다음에 재개한다 — 곧바로 재개하면 화면은 폴더 A인데 세션은 B가 된다.

`openWorkspaceById`는 `openFolder`와 같은 미저장 버퍼 경고를 지난다. 그 공통 부분
(open → SET_WORKSPACE → SHOW_WELCOME → 최근 목록 갱신)이 `activate()`로 추출됐다.

### 대화 이름 — `code.renameSession`

`SessionRecord.title?`(선택 필드)이 있으면 `sessionTitle()`이 그것을 쓰고, 없으면 예전처럼
첫 사용자 메시지에서 파생한다. `FileSessionStore.renameById`가 유일한 기록 지점이고
`updatedAt`·`revision`을 건드리지 않으며 `save()`를 쓰지 않는다(각각의 이유는
`source-revision.md` 2026-08-24 (14) 참조).

에이전트의 `renameSession`이 디스크와 함께 `activeRuns`·`sessions`의 **메모리 사본도**
갱신한다 — 디스크만 고치면 그 세션을 들고 있는 실행이 끝나면서 `save()`가 이름을 지운다.

`RecentsList`는 `ContextMenu`(탐색기와 같은 컴포넌트)로 우클릭/`Shift+F10` 메뉴를 열고,
이름은 **패널 안의 폼**으로 받는다. `window.prompt`는 Electron에서 렌더러 이벤트 루프를
막으므로 쓰지 않는다(`FileTree.submitRename`이 같은 판단을 이미 적어 두고 있다).

### 폴더 선택 자동 신뢰 — `trustPickedWorkspace`

`dialog.chooseWorkspace`만 `registerWorkspace(path, trustOnPick)`로 등록한다.
`workspace.open`(최근 목록)은 저장된 신뢰 값을 그대로 쓴다. `WorkspaceSetTrust`의 네이티브
확인 대화상자 규칙은 변하지 않았다 — 이 설정이 근거로 삼는 것은 렌더러 값이 아니라 방금
통과한 **네이티브 폴더 선택 대화상자**다.

### 작업 중 표시 — `status-orbit`

`.home-chat__status-dot`과 `.agent-chat__status-dot`에 **각각** 건다(두 방이 동시에
마운트돼 있어 한 클래스가 두 요소를 잡는다 — GUI_Plan 48 §4.3). `::before`가 궤도,
`::after`가 도는 점. 1.6초. 옛 `agent-chat-status-pulse`는 걷어냈다 — 남기면 궤도 상자
전체가 함께 깜빡인다. Home 쪽에는 그 펄스조차 없었다.

### 이미지 프리뷰 — `code.imagePreviewUrl`

`FileTree.openFile`의 `NOT_TEXT` 분기 **앞에** 이미지 갈래가 생겼다. 그 분기는 "이 앱은 이
파일을 보여 줄 수 없다"를 전제로 기본 앱에 넘기는데, 이미지에 대해서는 전제가 참이 아니다.

main은 세 관문을 통과해야 URL을 낸다 — `isPreviewableImage`(렌더러와 같은 술어) ·
`resolveExternalOpenTarget`(실행 파일 거부 + realpath 격리) · 32MB 상한. 발급은
`AssetUrlRegistry.issue(windowId, target, workspaceRoot)`이고 **digest를 넘기지 않는다**
(작업공간 파일은 바뀔 수 있다).

`EditorArea`는 `preview`가 실린 탭을 `<img>`로 그리고 그 탭을 항상 읽기 전용으로 둔다.
토큰이 만료되면 `onError`에서 한 번 재발급한다. [기본 앱으로 열기] 버튼이 예전의 자동
실행을 명시적 행동으로 옮긴 자리다. URL 발급이 실패하면 조용히 예전 경로로 떨어진다.


## 사이드바의 스크롤 영역은 하나다 (2026-08-24)

`.nav-recents`는 세그먼트·빠른 동작·provider 줄을 고정하고 **목록만** 스크롤하는 구조였고,
그 스크롤이 `.nav-recents__list`에 붙어 있었다. 1.5.21에서 "다른 폴더의 대화" 절을 그
**형제**로 추가하면서 그 전제가 깨졌다 — 절을 펼치면 목록의 공간을 빼앗아 첫 항목이 잘려
나갔고, 그 좌표에는 절의 토글이 그려져 **현재 폴더의 대화를 누를 수 없었다**(실측: 항목
311~368 · 절 323~439 · `elementFromPoint`가 토글 반환).

스크롤을 `.nav-recents__scroll` 래퍼로 올렸다. 목록은 `flex: none`으로 자기 내용만큼만
차지하고, 절과 함께 한 상자 안에서 흐른다.

**이 자리에 새 블록을 추가할 때는 반드시 그 래퍼 안에 넣는다.** 밖에 두면 같은 결함이
돌아오고, jsdom에는 레이아웃 엔진이 없어 컴포넌트 스위트가 그것을 잡지 못한다 —
`desktop/test/component/nav-recents-scroll-region.test.tsx`가 트리 구조로 그것을 강제한다.

## 2026-08-24 (12회차 R12-1) `provider_error` 하나에 두 실패가 묶여 있었다

`describeRunStop`(`desktop/src/agent/agentRunShared.ts`)은 `stopReason`만 보고 고정 문장을
돌려주었다. 그래서 **설정이 무효한 실패**가 "모델 서버와 통신하지 못해 실행이 멈췄습니다 …
서버가 살아 있다면 잠시 후 다시 요청하면 됩니다"로 나왔다.

실행 로그가 판정한다.

```text
provider  default-connect-api  attempt 1  status=error  durationMs=0
```

**0밀리초** — `OpenAICompatProvider.stream`이 네트워크 이전에 던지므로 서버로 나간 적이 없다.
사용자가 받은 지시("잠시 후 다시")는 영원히 통하지 않는 것이었다.

### 무엇을 바꿨고, 무엇을 일부러 바꾸지 않았나

- **새 `RuntimeStopReason`을 만들지 않았다.** 그 enum은 공유 런타임의 것이라 세 호스트에
  파급된다. 대신 이미 선택 인자였던 `context`에 `cause?: string`을 더했다 — `describeRunStop`과
  `runStopError` 양쪽 시그니처가 같은 모양으로 넓어진다.
- `PROVIDER_CONFIG_FAILURES` 표에는 **우리가 쓴 문장**만 등재한다(`requires a model`,
  `failed: 401|403`, `unsupported provider engine`, Smart Router 후보 없음). 맞으면
  `RUN_PROVIDER_CONFIG` · `retryable: false` · "설정을 고치기 전에는 다시 요청해도 같은 결과".
- **모르는 원인은 예전 문장 그대로다.** 이 파일 머리말의 "A wrong dedicated message is worse
  than a vague true one"이 그대로 적용된다 — 새 갈래는 확실한 것만 가져간다.
- 원인은 호출부가 이미 들고 있었다. `DesktopAgentRuntime`의 실행 루프가 **치명(`fatal`)**
  오류 이벤트의 메시지만 `fatalCause`에 남겨 두 호출부에 넘긴다. 치명적이지 않은 오류는 런이
  복구하고 계속 가므로 멈춘 이유가 아니다.
- 이 문장은 사용자만 읽는 것이 아니다. 같은 실행 루프가 그것을 **다음 턴의 시스템 메시지**로
  주입하므로(`[시스템] 직전 실행이 완료되지 못하고 중단되었습니다 — …`), 틀린 진단은 모델의
  다음 판단까지 오염시키고 있었다.
- 렌더러 계약은 그대로다. `ipcErrorText`의 `PREFIXES`에 `RUN_` 접두사가 없어 새 코드도
  `undefined`를 받고, 그래서 `describeRunStop`이 쓴 한국어 문장이 화면에 그대로 간다.
  `ipc-error-text.test.ts`가 그 사실을 새 코드에 대해서도 고정한다.
- **`CoworkRunService`의 호출부는 범위 밖이다.** 그쪽은 `summary`만 받아 원인을 알 수 없고,
  넓히려면 공유 코어의 `RuntimeSummary`를 건드려야 한다. 동작은 예전 그대로이므로 회귀는 없다.

## 2026-08-24 (12회차 R12-4·R12-10·R12-11) 화면이 말하는 방식 세 자리

- **R12-4** — `case "error"`의 "원인:" 줄이 `localizeRuntimeMessage(cause, "ko")`를 거친다.
  R9-7이 그 윗줄(`publicLine`)을 한국어로 고쳤을 때 이 줄은 그대로 뒀고, provider가 던진 영어가
  한국어 화면 한복판에 남았다. 언어를 `"ko"`로 두는 것은 **바로 윗줄과 같은 판단**이다 — 이
  표면 전체가 한국어를 전제하고 있고(R9-7), 그 전제를 설정에 따르게 만드는 것은 이 줄 하나가
  아니라 표면 전체의 문제라 별도 항목이다.
- **R12-10** — `StatusBar`가 `프로필 / 모델`을 조립할 때 모델이 빈 문자열이면 `Connect-API /` 로
  끝났다. 기본 provider 목록에 모델 없이 등록된 프로필을 고르면 **반드시** 이 상태가 된다.
  좌측 카드가 같은 상태를 이미 `nav.provider.noModel`("모델 미지정")로 말하고 있었으므로 그
  키를 함께 쓴다 — 새 문구를 만들지 않는다.
- **R12-11** — 12회차 보고서는 "한 오류에 표면이 넷"이라고 적었으나, 조사에서 **그 진단이
  부분적으로 틀린 것으로 드러났다.** 넷은 복사본이 아니라 상태·증거·진단·범위로 역할이
  다르고, 상단 배너는 `role="status" aria-live="polite"` 영역이라 없애면 스크린 리더가 결과를
  못 듣는다. 실제로 측정된 문제(②와 ③이 서로 다른 원인을 말함)는 R12-1이 해소했다. 남은 것은
  배너가 정보 대신 **지시**를 준다는 점뿐이라 `agentChat.aborted`를 사실 한 줄로 줄였다.

### R12-9 (홈 화면 중복) — CSS만으로 (2026-08-24 사용자 결정)

한 화면에 "폴더 열기"가 3번, "최근 대화"가 2번 나왔다. 좌측 사이드바와 본문이 같은 두
묶음을 각각 그리기 때문이다.

**본문 쪽을 지우지 않았다.** 사이드바를 접으면 두 묶음이 **DOM에서 아예 사라지므로**
(`{!collapsed && …}`, `RecentsList`의 `if (collapsed) return null;`), 본문 사본은 그때의
유일한 접근로다. 그리고 접힘 상태는 `NavigationSidebar`의 지역 상태(`useState` +
`localStorage`)라 `HomeTab`이 알 수 없다.

그래서 상태를 위로 끌어올리는 대신 **DOM에 이미 있는 사실**을 읽는다.

```css
.app-body:has(> .nav-sidebar:not(.nav-sidebar--collapsed)) .home-tab__quick,
.app-body:has(> .nav-sidebar:not(.nav-sidebar--collapsed)) .home-tab__recents { display: none; }
```

잃는 것이 없음을 먼저 확인했다: 두 목록은 **같은 데이터**다(양쪽 다
`code.listSessions({ workspaceId })`). 사이드바는 거기에 `listRecentSessions()`(다른 폴더의
대화)까지 더한 상위집합이고, 세 버튼도 같은 세 동작이다. `display: none`이라 접근성
트리에서도 빠져 스크린 리더가 같은 항목을 두 번 읽지 않는다.

**실패 방향**: 선택자가 안 맞으면 규칙이 적용되지 않고 예전 모습으로 돌아간다 — 중복이
다시 보일 뿐 기능이 사라지지 않는다. 다만 그것이 **조용한** 무력화이므로,
`desktop/test/unit/home-duplicate-nav.test.ts`가 규칙이 기대는 전제 넷(사이드바가
`.app-body`의 직계 자식 · 접힘이 클래스로 드러남 · 접으면 DOM에서 사라짐 · 두 목록이 같은
데이터)을 고정한다. 전제가 바뀌면 그 테스트가 먼저 말한다.

### R12-1 후속 — Cowork 표면에도 원인이 닿는다 (2026-08-24 사용자 결정)

`CoworkRunService`는 `executeRuntime`의 **반환값**만 받으므로, 설정이 무효해서 실패한
작업이 작업 목록에 "모델 서버와 통신하지 못해 … 잠시 후 다시 요청하면 됩니다"로 기록됐다.
그 안내는 영원히 통하지 않고, 기록은 남는다.

코어의 `RuntimeSummary`를 넓히지 않았다 — 그 타입은 세 호스트가 함께 쓰고, 이 사실이 필요한
것은 데스크톱의 실행 경로뿐이다. 대신 `agentRunShared.ts`에 교차 타입을 뒀다.

```ts
export type DesktopRunSummary = RuntimeSummary & { fatalCause?: string };
```

`DesktopAgentRuntime.executeRuntime`이 반환 시점에 `fatalCause`를 실어 보내고
(`return { ...summary, ...(fatalCause ? { fatalCause } : {}) }`), Cowork가 그것을
`describeRunStop`에 넘긴다. 이제 `run.failed` 이벤트와 작업 기록이 **같은 진단**을 말한다.

선택 필드인 것이 요점이다: 치명 오류 없이 끝난 런에는 없고, 그때는 예전 문장 그대로다.
`executeRuntime`의 다른 호출부(`DesktopAgentRuntime`의 Code/Home 런)는 반환값을 쓰지 않으므로
영향이 없다.

## 2026-08-24 (12회차 마지막 셋) — 진단 문구 · 확장 아이콘 · 명령줄 진입

### `/doctor`는 probe하지 않는다고 말한다

`SlashCommandRegistry.doctorText`의 헤드라인이 조건 없는 `"doctor: ok"`였다. provider 줄
자체가 그 목록에 없으므로 서버가 죽어 있어도 "ok"였다.

probe를 넣지 않은 이유는 **지연**이다. 이 함수가 하는 일은 전부 로컬이고(비밀 저장소 읽기,
모듈 로드, `git rev-parse`) 채팅 중에 치는 즉답 명령인데, provider probe는
`PROVIDER_PROBE_TIMEOUT_MS`(5초)를 쓴다 — 서버가 죽어 있을 때 정확히 그 5초를 기다리게 되고,
그때가 사용자가 답을 가장 급하게 원하는 순간이다. 그래서 지연 0으로 **무엇을 보지 않았는지**
말하고 살아 있는 확인이 어디 있는지 가리킨다.

### `DiagnosticsModal` — 닿는 것과 그 모델이 거기 있는 것

**probe는 이미 있었다.** 9회차 R9-3이 활성 프로필의 `connected`(= `useProviderStatus`의
실제 probe, 최대 8초)를 이 화면에 붙여 뒀다. 12회차 보고서가 "도달성 probe 없음"이라고
적은 것은 잘못 읽은 것이고, 고치기 전에 확인해 철회했다.

실제로 비어 있던 것은 **`modelStatus`**다. 상태 표시줄과 사이드바는 "설정된 모델이 이
endpoint에 없다"를 말하는데 진단 화면만 말하지 않았다. 그런데 그 불일치야말로 **연결은
되는데 답은 다른 모델이 하는** 상태를 만든다(llama.cpp는 요청의 이름을 무시한다).

윗줄과 같은 규칙을 따른다: 새 검사를 돌리지 않고 다른 화면과 **같은 값**을 읽는다.
`unverifiable`(목록을 주지 않는 endpoint)과 `unknown`(검사 전)에는 아무것도 표시하지 않는다.

### `folderArgv.ts` — 명령줄 폴더 인자 (R12-13)

| export | 하는 일 |
| --- | --- |
| `folderArgFrom(argv, { packaged })` | argv에서 폴더 인자를 고른다. 없으면 `undefined` |

`packaged`가 앞에서 몇 개를 건너뛸지 정한다 — 패키징된 앱은 `[exe, ...args]`, `electron .`은
`[electron, appPath, ...args]`. 플래그는 `startsWith("-")` 하나로 거른다: 개별 목록을
유지하면 다음에 추가되는 스위치를 놓치지만 이 규칙은 놓치지 않는다(Squirrel·safe-mode·
Chromium 스위치가 모두 걸린다).

**경로의 실재는 보지 않는다.** `WorkspaceService.registerWorkspace`가 이미 `realpath` +
`isDirectory`로 확인하고 던진다 — 같은 검사를 두 곳에 두면 둘이 갈라진다. 그래서 이 함수는
순수하고, 프로세스 없이 시험할 수 있다.

#### 두 진입점, 그리고 신뢰

```text
꺼져 있을 때   main.ts 부트스트랩에서 process.argv → registerWorkspace(path, false)
               렌더러의 부팅 순서가 listRecent()[0] 을 열므로 새 IPC가 필요 없다
켜져 있을 때   singleInstance 의 second-instance argv → 같은 등록 + publishShellEvent
```

두 번째가 12회차에 새로 드러난 부분이다. 앱에 단일 인스턴스 잠금이 있어서 **켜져 있을 때의
요청은 전부 그 핸들러로 가는데, 그것이 `argv`를 통째로 버리고 있었다.** 시작 경로만 고치면
반쪽 기능이 된다.

**두 경로 모두 `trusted: false`로만 등록한다.** 자동 신뢰의 근거는 네이티브 폴더 대화상자라는
OS 제스처이고(`DialogChooseWorkspace` 주석), argv는 그것이 아니다. 사용자는 상태 표시줄의
[폴더 신뢰] → Electron 네이티브 확인으로 승격한다. `folder-argv.test.ts`가 그 두 자리를
고정한다 — 하나라도 `true`가 되면 argv로 신뢰 경계가 넘어간다.

### `IpcRouter.publishShellEvent` — 셸이 만든 이벤트

지금까지 렌더러로 가는 이벤트는 전부 에이전트에서 왔고 봉투를 만드는 곳이 `relayEvent`
하나였다. main이 직접 알릴 일이 생기면서 두 번째 발신자가 생겼다.

**봉투를 직접 조립하면 안 된다.** preload의 구독자는 봉투의 `payload`를 **이벤트 자체**로
읽으므로(`listener(data.payload as DesktopAgentEvent, …)`), `webContents.send(channel,
{ type, payload })` 형태는 렌더러에서 `event.type === undefined`가 되어 조용히 버려진다.
로그에도 오류에도 흔적이 없다 — 실제 앱을 두 번 띄워 보고서야 드러났다. **같은 이유로 기존
`app.safeMode.entered`도 도달한 적이 없었고**, 그 줄도 함께 고쳤다.

그리고 받는 쪽도 같은 규약을 따라야 한다: `payload`가 곧 이벤트이므로 `workspaceId`는
**최상위**다. 보내는 쪽만 고치고 `event.payload.workspaceId`를 읽던 상태가 한 번 더 있었고,
이것도 실측으로만 드러났다. `folder-argv.test.ts`의 "셸 → 렌더러 이벤트 형태" 묶음이 이제
양쪽을 함께 고정한다.

## 2026-08-25 (13회차) — 버려지던 이벤트 둘, 그리고 편집기가 이미지에 한 말

### `run.status` · `run.recovery` — `forwardRuntimeEvent` 의 빠진 두 갈래

`DesktopAgentRuntime.forwardRuntimeEvent` 의 switch 에 `status` 와 `recovery` 갈래가
**둘 다 없었다.** CLI(`ttyRenderer`)와 확장(`SidebarChatProvider`)은 예전부터 표시한다.

**R13-3**: provider 호출 하나가 78초였는데(중앙값 4.1초) 화면에는 실행 중 표시 하나뿐이었다.
1.5.28이 바로 그 경우를 위해 만든 경과 알림이 이 호스트에만 닿지 않았다.

`status` 를 전부 보내지 않는다 — `updateKey` 가 stall 인 것만이다. 그 키가 "왜 오래 걸리나"
계열 전부이고(무응답·응답 중 경과·도구 실행 중·승인 대기), 나머지(반복 준비, 토큰 수)는
데스크톱이 이미 도구 카드로 보여 주므로 보내면 잡음만 는다.

| 이벤트 | 성격 | 어디에 |
| --- | --- | --- |
| `run.status` | **지금 상태** | 런마다 마지막 하나(`UiRunState.runStatus`), 실행 중 배너에 |
| `run.recovery` | **그 시점에 일어난 일** | 타임라인 항목(`kind: "recovery"`), 폐기된 문단 바로 뒤에 |

`run.status` 를 배너에 둔 이유: 새 자리를 만들지 않고 **이미 보고 있는 줄**에 붙인다. 그
영역은 이미 `aria-live="polite"` 라 스크린 리더도 경과를 듣는다. 런이 끝나면 지운다 —
끝난 일의 "오래 걸리는 중"은 지금 상태가 아니다.

**R13-9**: 도구 없이 나온 답을 런타임이 폐기하고 다시 시키는데, 폐기는 대화 이력에서만
일어나고 화면에서는 일어나지 않는다 — 그 문단은 이미 `text-delta` 로 흘러간 뒤다. 지우지
않는다(사라지는 글이 더 혼란스럽고, 읽은 것을 없던 일로 만들 수 없다). 대신 그 사이에
왜 또 나오는지를 적는다. 시각 형태는 `run-cancelled` 를 따른다 — 둘 다 대화가 아니라
**실행에 일어난 일**이고, 새 시각 언어를 만들 이유가 없다.

두 이벤트 모두 보내기 전에 `localizeRuntimeMessage(…, "ko")` 를 거친다(R9-7과 같은 판단).

#### 주석의 따옴표가 계약 테스트를 깼다

`ipc-event-contract.test.ts` 가 새 타입 옆 **주석 안의 인용부호**를 이벤트 타입으로 읽어
`['stall', '작업 중…']` 을 유령 타입으로 보고했다. 그 파일 머리말이 이미 같은 부류를
경고한다(*"No semicolons in comments inside this union"*). 이 선언 블록의 주석에서는
큰따옴표를 쓰지 않는다 — 그 제약을 주석에 함께 적어 두었다.

### 편집기가 이미지 미리보기에 하던 말 (R13-5 · R13-6 · R13-7)

`EditorArea` 의 도구 모음을 이미지 탭이 통째로 물려받고 있었다.

| 증상 | 실측 | 고침 |
| --- | --- | --- |
| 읽기 전용 사유가 하나뿐 | 435바이트 PNG 에 "큰 파일 읽기 전용" | `active.preview` 면 `editor.readOnlyPreview` |
| 언어 선택기가 살아 있음 | PNG 에 대해 **활성**(나머지 넷은 옳게 비활성) | 미리보기에서 가림 |
| `언어` 라벨이 세로로 쪼개짐 | 24px 폭 · 45px 높이 = 2줄 | 라벨이 줄어들지 않게 |

읽기 전용 사유는 R12-1과 같은 부류다 — `readOnly` 가 서는 조건이 둘인데 라벨이 하나여서
**사유가 틀렸다.** 프리뷰 여부를 먼저 본다: 이미지가 임계값을 넘길 만큼 클 수도 있는데,
그때 사용자가 알아야 하는 것은 크기가 아니라 "미리보기라서 못 고친다"이다.

라벨 쪼개짐의 원인은 `tokens.css` 의 폼 원시형 `select { width: 100% }` 이고,
**`composer-styles.test.ts` 가 기록한 것과 같은 뿌리**다(거기서는 같은 원시형이 채팅
입력창을 16px 로 만들어 "타이핑이 안 된다"로 보고됐다). 원시형은 건드리지 않는다 — 지우면
저장소의 다른 화면 수십 곳이 함께 움직인다. 라벨만 줄어들지 않게 한다.

`저장`·`따라가기` 는 남겼다. 따라가기는 파일이 외부에서 바뀌면 다시 읽는 것이라 이미지에도
뜻이 있다 — 필요 이상으로 걷어내지 않았다.

---

## 14회차 평가 수정 (1.5.33, 2026-08-25)

10건 전부 고쳤다. 공통점이 하나다 — **앱이 이미 아는 사실이 화면에 없었다.**

### 실행 중 끼어든 메시지를 그린다 (R14-2)

`RunTimeline.flattenEvents` 에 `run.queue.updated` 갈래를 넣었다. 그 이벤트는 예전부터
텍스트를 싣고 왔지만 렌더러에 **소비자가 하나도 없었다** — 13회차의 `status`·`recovery` 와
같은 모양이다.

| action | 그리나 | 왜 |
| --- | --- | --- |
| `injected` | **그린다** | 자기 런을 갖지 않는다. 이것만이 화면에 남을 자리가 없었다 |
| `added` · `abort-redirect` | 안 그린다 | 차례가 오면 `run.started` 가 텍스트를 싣고 온다 |
| `drained` · `cleared` · `cancelled-all` | 안 그린다 | 텍스트가 없거나 이미 그려졌다 |

`ApplicationEvent` 에 `RunQueueUpdatedEvent` 를 선언했다. 타입에 없으면 화면 코드가 그
갈래를 쓸 수 없다.

### 실행되지 않은 명령의 표식 (R14-1)

`TimelineItem` 의 `user` 에 `forwardedCommand` 를 더했다. 붙는 조건은 두 곳이다.

```text
살아 있는 런   userMessageByRun 의 글이 슬래시 모양이고 commandResultByRun 에 카드가 없을 때
복원된 이력    저장된 user 메시지가 슬래시 모양일 때 — 이 호스트가 실행하는 명령은 세션을
              건드리지 않으므로(runCommand 는 읽기만 한다) 남아 있으면 전달된 것이다
```

`looksLikeSlashCommand` 는 **명령인지 판정하지 않는다.** 이 표식이 붙는 조건이 "모델에게
보냈다"이므로 그 문장은 여기 오는 모든 메시지에 참이고, 그래서 모양 검사로 충분하다 —
틀려도 거짓이 되지 않고 군더더기가 될 뿐이다. `/home/user/notes.md` 처럼 경로를 적은
문장은 첫 낱말 안에 슬래시가 또 있어 걸리지 않는다.

### 설정이 어느 호스트에서 동작하는지 (R14-3)

`SettingDescriptor.hosts` 를 더했다. **없으면 셋 다**이고 그것이 거의 모든 키다.

```text
선언   scripts/settings-registry-overrides.json 의 byKey (§8.3.3 이 정한 단일 출처)
전달   생성기 → settingsRegistry.generated.ts → settings.getSchema → preload DTO
표시   RegistrySettingsPanel 이 desktop 이 빠져 있으면 registry.otherHostsOnly 를 그린다
```

지금 붙은 것은 `runtime.autoContinueUntilComplete` 와 `runtime.maxAutoContinues` 둘뿐이다.
`goal.maxAutoContinues` 는 이름이 닮았지만 **별개 설정**이라 붙이지 않았다.

### 설정 창을 특정 항목으로 연다 (R14-6)

`SHOW_SETTINGS` 에 `section` 을 더했고 `AppState.settingsSection` 이 그것을 나른다.
`SettingsModal` 은 `CATEGORY_IDS` 에 있는 값만 받고 나머지는 무시한다 — 목록에 없는 항목을
고르면 어느 패널도 그리지 않는 빈 창이 된다. 창을 닫을 때 값을 비운다.

첫 소비자는 꺼진 터미널 토글이다. 그 버튼은 이제 `터미널 (꺼짐)` 이라 적고 `code` 항목으로
데려간다. 비활성으로 만들지 않는다 — 누르면 갈 수 있어야 한다는 것이 9회차 C-5 의 결론이다.

### 나머지

| 항목 | 어디 | 무엇 |
| --- | --- | --- |
| R14-4 | `IpcRouter` 신뢰 대화상자 | `detail` 에 `abbreviateHomePath(rootPath)` 한 줄. 계정명은 여전히 `~` 로 가린다 |
| R14-5 | `ConversationRuntime` activity 갈래 | 첫 발견에서 `lastHiddenStatusAt` 을 함께 맞춰 첫 경고가 `stallWarnMs` 뒤에 온다 |
| R14-5 | `runtimeMessages` | 숨은 출력 종류 셋을 **일반 규칙 앞에** 놓는다 — 첫 규칙에서 멈추는 계층이라 순서가 계약이다 |
| R14-7 | `RecentsList` | `workspaceId` 가 바뀌면 `notice` 를 지운다. `load` 에 걸지 않는다 — 이름 바꾸기 결과는 남아야 한다 |
| R14-8 | `Composer` | 신뢰 안 된 상태에서 스킬 문구 **대신** `composer.untrusted` 를 보인다. `AgentChat` 도 `workspaceTrustLevel` 을 넘긴다 |
| R14-10 | `homeGreeting` | 오후 경계를 12로. 고친 것은 구현이 아니라 `GUI_Plan 48 §4.13` 명세다 |

### 테스트

```text
desktop/test/component/run-timeline-r14.test.tsx        9건  주입 렌더 · 명령 표식
desktop/test/component/composer-untrusted-note.test.tsx  5건  두 표면 · 값 없는 호출자
desktop/test/unit/r14-fixes.test.ts                     12건  신뢰 창 · 터미널 · 알림 · 호스트 표시
test/r14-fixes.test.ts                                  10건  번역 · 초기화 · 레지스트리 · 개발자 문구
```

역검증했다: `looksLikeSlashCommand` 를 `false` 로, `injected` 갈래를 `break` 로 되돌리면
**그 4건만** 실패하고 음성 단언 5건은 그대로 통과한다.

---

## 14회차 후속 결정 (1.5.34, 2026-08-25)

### 신뢰에 관해 **아무 말도 하지 않는** 등록 (A-1)

`registerWorkspace(rootPath, trusted)` 의 세 번째 상태다.

| 값 | 세션 | 저장값 | 쓰는 곳 |
| --- | --- | --- | --- |
| `true` | 신뢰함 | `true` | 폴더 대화상자(OS 제스처) |
| `false` | 신뢰 안 함 | `false` | 명시적 강등 |
| `"unchanged"` | 신뢰 안 함 | **건드리지 않음** | 명령줄 · 두 번째 실행 |

종전에는 명령줄 경로가 `false` 를 썼고 `pushRecent` 가 기존 항목을 교체하므로 **디스크의
신뢰 값이 지워졌다.** 원칙(argv 는 OS 제스처가 아니다)은 그대로 두고, 사용자가 전에 내린
결정만 살린다.

같은 세션에서는 `byId` 캐시가 신뢰 없는 identity 를 들고 있으므로 최근 목록으로 다시 열어도
신뢰 없이 열린다 — 세션 단위 결정이므로 그것이 맞다.

### 자동완성이 권하지 않는 명령 (A-2)

`readOnlySlashCommands.ts` 의 `isSuggestibleCommand(name)`. `listSlashCommands` 가 이것으로
거르므로 **공유 레지스트리는 줄지 않는다** — CLI·확장의 목록은 그대로다.

```text
기준   이 호스트가 실행하지 않으면서, 흉내가 **파일을 쓰는** 명령
지금   /undo · /redo
안 뺌  /plan-execute · /autopilot — 요청으로 전달되는 것이 정상이다
남김   손으로 치면 R14-1 표식이 붙는다. 권하지 않는 것과 적는 것은 다른 층이다
```

### argv 파서가 앱 경로를 세지 않는다

`folderArgFrom(argv, { packaged, appPath })` — `appPath` 가 **필수**다. 컴파일러가 모든
호출부에 강제한다.

```text
종전   개발 실행이면 두 칸 건너뛴다        ← 런처가 스위치를 앞에 넣으면 깨진다
지금   argv[0](실행 파일)만 건너뛰고,
       플래그와 **appPath 와 같은 경로**를 건너뛴다
```

Playwright 는 `["--inspect=0", "--remote-debugging-port=0", ...args]` 로 띄우므로 앱 경로가
두 칸 뒤가 아니라 세 칸 뒤에 있었다. 그 결과 앱이 자기 설치 폴더를 작업공간으로 등록했고,
E2E 148건 중 63건이 엉뚱한 폴더를 열었다. 상대 경로(`electron .`)도 절대 경로로 맞춰
비교한다.

### Home 대화 목록의 계약 (E2E 갱신)

12회차 R12-9 의 결정을 테스트가 따라가지 못하고 있었다. 이제 두 방향을 모두 고정한다.

```text
사이드바 펼침   .nav-recents 가 보이고 .home-tab__recents 는 숨는다 (한 벌만)
사이드바 접힘   .home-tab__recents 가 돌아온다 (유일한 접근로가 되므로)
```

### 테스트

```text
desktop/test/unit/workspace-service.test.ts        +5  argv 신뢰 보존 · 강등은 그대로
desktop/test/unit/read-only-slash-commands.test.ts +4  권하지 않는 명령의 기준
desktop/test/unit/folder-argv.test.ts              재작성  Playwright argv 형태 포함
desktop/test/e2e/home-chat-roundtrip.spec.ts       +1  접었을 때 목록이 돌아온다
```

---

## 15회차 평가 수정 — Cowork (1.5.35, 2026-08-25)

일곱 전부 고쳤다. 절반이 14회차와 같은 모양이다 — **앱이 아는 것을 화면에 못 내보낸다.**

### Cowork 오류가 한국어로 도달한다 (R15-1)

두 곳이 짝이다. 하나만 고치면 아무것도 바뀌지 않는다.

```text
preload   CODED_METHODS 에 Cowork 여섯을 넣는다 → 코드가 메시지 접두사로 실려 온다
렌더러    formatError 가 ipcErrorCode() 로 그 접두사에서 코드를 꺼낸다
          (`value.code` 는 contextBridge 를 넘으며 사라진다)
```

목록에 넣은 여섯과 **각각의 표시 자리**다. `ipc-wiring-contract` 가 이 짝을 강제한다.

| 메서드 | 실패가 표시되는 자리 |
| --- | --- |
| `CoworkApplyProposal` | `CoworkContext.applyProposal` · `ProposalCard.apply/reject` |
| `CoworkStartTask` · `CoworkStartDocumentAi` · `CoworkStartImageJob` | `CoworkContext` (formatError) |
| `CoworkExport` | `ArtifactCard.beginExport` · `ArtifactPanel.beginExport` |
| `CoworkOpenProject` | `CoworkContext.loadProject` (catch → formatError) |

접두사만 붙이고 표시 자리를 두면 사용자가 `PROPOSAL_CONFLICT: …` 를 읽는다 — 그래서 원문을
그대로 쓰던 셋을 함께 고쳤다.

**남는 구멍**: 목록에 없는 Cowork 메서드는 여전히 코드 없이 도착해 경계 문장으로 떨어진다.
그 목록은 좁게 유지하는 자리라 의도한 상태이고, 새 코드를 문구로 바꾸고 싶어지면 그때
표시 자리를 확인하고 함께 등재한다.

### 제안 줄이 바뀔 내용을 그린다 (R15-2)

`normalizeOperations` 를 다시 썼다. 계약(`DocumentPatchOperation`)은 건드리지 않는다.

```text
insertBefore/After   추가: <nodes 의 글 앞부분>
replaceNode          교체: <node 의 글>
replaceText          고침: <text>
setAttribute         속성: <key> = <value>
deleteNode           삭제: 블록 <짧은 id>   ← 지울 원문은 op 에 없다. 지어내지 않는다
모르는 종류           <type>: <짧은 id>      ← 종전 모양을 남기되 UUID 는 줄인다
```

`nodeText` 는 `content`/`nodes`/`rows`/`cells` 를 훑어 표·목록처럼 중첩된 것도 읽는다.
80자에서 자른다. 같은 줄이 둘 이상이면 `1/2`·`2/2` 를 붙인다 — `[선택 적용]` 이 뜻을
가지려면 서로 달라야 한다. `opId` 는 그대로 나간다(적용이 보내는 값이다).

`ProposalCard` 에서 `export` 한다 — 렌더링을 띄우지 않고 이 판정만 시험하기 위해서다
(`isEmptyDocument` 와 같은 방식).

### 실패가 성공 경로를 실행하지 않는다 (R15-4)

```text
createProject   Promise<void> → Promise<boolean>
호출부          if (!created) return;  을 지우기·닫기 **앞에** 둔다
알림            CoworkNotice 가 useWorkspaceTrust 로 [폴더 신뢰] 를 낸다
                — RunTimeline 과 같은 훅. 신뢰 승격 경계를 둘로 만들지 않는다
```

### 프로젝트 목록이 스스로 갱신된다 (R15-5)

```text
계약      ApplicationEvent 에 CoworkProjectCreatedEvent / CoworkProjectDeletedEvent
발신      CoworkContentService.createCoworkProject 끝에서 emit (삭제와 같은 자리)
리듀서    UiRunState.projectRevision 을 두 사건에서 올린다 — 목록은 담지 않는다
소비      RecentsList 는 kind === "projects" 일 때만 그 신호를 본다
```

세션 목록은 이 신호를 보지 않는다 — 프로젝트가 생겼다고 대화 목록을 다시 읽을 이유가 없다.

### 탭 줄 (R15-3)

```text
측정   탭 줄 198px · 세 탭의 내용 224px → 26px 부족. flex 를 어떻게 나눠도 잘린다
고침   펼친 상태에서 .nav-segment__icon 을 접는다 (아이콘 셋 + 여백 ≈ 70px)
       접힌 상태는 아이콘만 남는 자리라 그대로 둔다
곁들임 Cowork 아이콘을 ▦ 로 — Home 과 같은 ✦ 였고, 접으면 둘이 완전히 같아 보였다
```

`flex: 1 1 auto` 도 함께 남긴다(내용 기준 분배). 폭이 정말 모자랄 때는 그때 ellipsis 가
정직하게 줄인다.

### 나머지

| 항목 | 무엇 |
| --- | --- |
| R15-6 | 산출물이 없으면 서랍을 닫아 둔다. 처음 생길 때 **한 번만** 자동으로 연다 |
| R15-7 | `cowork-topbar__project-form-actions` — 이름이 관리 팝오버와 겹치지 않게 |

### 줄 끝에 민감했던 세 곳

14회차 병합의 체크아웃이 작업 사본을 CRLF 로 만들면서 **코드가 바뀌지 않았는데** 깨졌다.
읽는 쪽을 줄 끝에 무관하게 고쳤다.

```text
folder-argv.test.ts     App.tsx 를 읽고 \r\n → \n
extensions.test.ts      extractMessageTypes 가 입력을 먼저 정규화 + union 끝을 못 찾으면 단언
settings 레지스트리      생성기를 다시 돌려 LF 로 맞췄다(내용 변화 0)
```

### 테스트

```text
desktop/test/unit/r15-fixes.test.ts              16건  일곱 항목의 배선·조건
desktop/test/component/proposal-change-list.test.tsx  12건  op 종류별 렌더 · 구별 · 잘림
desktop/test/component/cowork-visibility.test.tsx     +1건  탭 아이콘이 서로 다른가
desktop/test/contract/ipc-wiring-contract.test.ts     갱신  코드 메서드 여섯과 그 표시 자리
```

역검증: `ipcErrorCode` 를 `.code` 로, `describeOperation` 을 종전 fallback 으로 되돌리면
제안 테스트 12건 중 8건과 코드 단언 1건이 실패한다.

## Cowork 레이아웃 — 닿을 수 있는가 (2026-08-25)

`innerText` 가 정상으로 보이는데 컨트롤에 닿을 수 없는 결함이 이 저장소에서 네 번 나왔다
(15회차 R15-3 탭 잘림 · R15-6 서랍 겹침 · 16회차 R16-2 승인 버튼 · R16-9/10). 확인 방법은
언제나 같다: `getBoundingClientRect` 로 좌표를 재고 `elementFromPoint` 가 **그 컨트롤
자신**을 돌려주는지 본다. `null` 이면 뷰포트 밖이고, 다른 요소면 덮여 있다.

| 규칙 | 파일 | 왜 |
| --- | --- | --- |
| `.composer__row` / `.cowork-composer__row` 의 `flex-wrap: wrap` | `components.css` | 입력칸의 `min-width: 16rem` 바닥이 flex 축소보다 세다. 좁으면 전송 버튼이 밖으로 밀렸다(실측 +18px). 감싸면 아래로 간다 |
| 전송·중단의 `margin-left: auto` | `components.css` | 감쌌을 때 오른쪽 정렬. 한 줄일 때는 여백이 0 이라 배치가 그대로다 |
| `.cowork-tab__splitter--artifact` 의 오버레이 위치 | `layout.css` (`@media max-width: 1439px`) | 서랍만 흐름에서 빠지고 손잡이는 남아, 손잡이가 창 가장자리로 밀린 뒤 서랍에 덮였다. `right` 에 서랍과 **같은 상한**을 적용해야 `max-width` 에 걸린 서랍과 어긋나지 않는다 |

테스트: `desktop/test/unit/r16-fixes.test.ts` 의 R16-9 · R16-10 절.

### 그리고 그것을 지키는 두 게이트 (2026-08-25)

| 게이트 | 무엇을 막나 |
| --- | --- |
| `desktop/test/e2e/cowork-controls-reachable.spec.ts` | 실제 Chromium 에서 `elementFromPoint` 로 "닿는가"를 잰다. jsdom 에는 레이아웃이 없어 단위·컴포넌트 테스트가 볼 수 없는 성질이다. 되돌림 실험으로 물리는 것을 확인했다(전송 버튼 넘침 56px · 손잡이 `covered-by:div.artifact-panel__content`) |
| `scripts/verify-renderer-i18n.mjs` | 화면에 글자를 그리면서 `t()` 를 한 번도 안 쓰는 컴포넌트. `quality:static` 에 등록. 스캔 전에 제네릭 타입 인자를 지운다 — `useRef<T>(null)` 의 `>`…`<` 를 JSX 텍스트로 읽는 오탐이 처음 실행에서 셋 나왔다 |

## Cowork 작업이 닿을 수 없는 파일을 가리킬 때 (2026-08-25)

`workspaceFileMentions.ts` 의 두 함수.

| 함수 | 하는 일 |
| --- | --- |
| `workspaceFileMentions(goal)` | 목표 문구에서 Cowork 가 직접 열 수 없는 파일 이름을 최대 5개. 한국어 조사(`판매기록.csv에서`)와 경로 앞머리(`지난요약/…`)를 다듬는다 |
| `unreachableFileMentions(goal, artifactNames)` | 위에서 **이미 프로젝트에 들어와 있는 것**을 뺀다. 확장자를 뗀 이름으로 들어온 경우도 본다 |

`TaskSidebar` 가 문서 작업일 때만 쓰고, **막지 않고 알리기만 한다** — 우리가 못 알아본
방식으로 이미 가져왔을 수 있고, 그때 제출을 막으면 맞는 작업을 못 만들게 된다.

## 되돌리기 (17회차 R17-4 · 2026-08-26)

체크포인트는 `RunUndoManager` 가 실행 전에 만들고 실행 뒤에 커밋한다. 문제는 그것을
**부를 길**이었다: 슬래시 `/undo` 는 이 호스트가 에이전트에게 요청으로 넘기므로 모델이
받아 흉내 낼 수 있다(R14-1). 그래서 모델을 거치지 않는 전용 IPC 를 두었다.

| 층 | 무엇 |
| --- | --- |
| `IpcMethods.CodeUndoRun` | `{ workspaceId, runId }` |
| `DesktopAgentRuntime.undoRun` | 신뢰·`readOnly`·실행 중을 거절하고, `runId` 로 체크포인트를 찾아 `planRestore` → `applyRestore(…, false)` |
| `preload.code.undoRun` | `CODED_METHODS` 에 있다 — 실패마다 사용자가 할 일이 다르다 |
| `RunResultCard` | `checkpointAvailable` 일 때만 버튼. `idle → confirm → busy → done` |

**`force` 를 노출하지 않는 것이 설계다.** 그것은 실행 이후 사용자가 손댄 내용을 덮으므로
버튼 하나에 실릴 수 없다. 충돌하면 무엇이 충돌인지 말하고 멈춘다.

알려진 한계: **재시작 뒤에는 버튼이 없다.** 카드가 `changeSummaryByRun` 에서 만들어지는데
복원된 이력에는 그 값이 없다. 체크포인트 자체는 디스크에 남는다.

## 변경 사항 패널 (17회차 R17-2·R17-3)

| 함수 | 파일 | 하는 일 |
| --- | --- | --- |
| `touchedFile(toolName, output)` | `panels/touchedFile.ts` | 파일을 바꾸는 도구의 출력 JSON 에서 경로와 치환 수를 뽑는다. 읽히지 않으면 `undefined` — 호출부가 예전처럼 원문을 그린다 |
| `planStatusLabel(t, status)` | `panels/RightPanel.tsx` | 계획**과 도구** 상태를 문구 표로. 도구가 내는 값은 `running`/`completed`/`failed` 셋이고 모두 표에 있다 |

React 를 끌어오지 않는 자리에 `touchedFile` 을 따로 둔 이유는 단위 테스트가 패널 전체와
그 뒤의 컨텍스트를 세우지 않고 부를 수 있어야 하기 때문이다.

## 실패를 몇 번 말하는가 (19회차 R19-2·R19-3·R19-4)

죽은 엔드포인트로 메시지를 보냈을 때 한 번의 실패가 화면에 **다섯 번** 적혔다. 그중
사용자를 다음 행동으로 데려가는 것은 `RUN_PROVIDER_ERROR` 카드 하나뿐이었다.

| 함수 · 자리 | 파일 | 하는 일 |
| --- | --- | --- |
| `runStopError(stopReason, text, {cause})` | `agent/agentRunShared.ts` | 원인을 `detail`로 싣는다. `errorDetail`로 마스킹·절단하고, 우리가 쓴 문장이면 `localizeRuntimeMessage`로 옮긴다. 메시지와 같으면 싣지 않는다 |
| `case "error"` | `agent/DesktopAgentRuntime.ts` | `event.fatal`이면 `run.output.delta` 주입을 **하지 않는다** — 뒤따르는 `run.failed` 카드가 같은 사실을 더 갖춰 말한다 |
| `ErrorCard` | `tabs/code/chat/ErrorCard.tsx` | 순서가 message → hint → `<details>` 접힌 원인. 따라야 할 문장이 먼저고 증거가 나중이다 |
| `CoworkErrorCard` | `tabs/cowork/TaskThread.tsx` | `hint`·`detail`을 함께 그린다. 그전에는 `message` 하나뿐이라 주입된 줄을 없애면 여기서만 원인이 사라졌다 |
| `CoworkErrorCard` — 본문 문장 | `tabs/cowork/TaskThread.tsx` | **82회차 R82-A.** `localizedIpcError(t, error)` 로 `code` 를 먼저 본다. 전에는 `message` 만 그려 `IMAGE_CAPABILITY_NOT_SUPPORTED` 가 한국어 화면에 영어로 똄다 — Code 탭 `ErrorCard` 는 같은 규칙을 이미 쓰고 있었다(§9) |

주입된 줄을 지우는 것이 안전한 근거: 그 줄은 `run.output.delta`라 **렌더러 상태에만**
쌓이고, 저장되는 대화(`BackfillMessage`는 `role`·`content`뿐)에는 들어가지 않는다 —
다시 열면 어차피 사라지던 글이다. 세 화면(Code·Home·Cowork)이 모두 `run.failed`로 카드를
그리므로 오류를 잃는 곳은 없다.

**상단 배너(`agentChat.aborted`)는 지우지 않았다.** 중복처럼 보이지만 그것은 실행 상태
스트립(`role="status"`)이고 타임라인과 함께 스크롤되지 않는 것이 일이다 — "지금 돌아가고
있나"의 고정된 답이라 지우면 실패 상태 표시가 사라진다.

### 연결 끊김 배지 (R19-3)

`title-bar__disconnected`가 `<span>`이었다(실측: cursor `auto`, `title` 없음). 앱은 연결이
끊긴 것을 알고 화면에도 띄웠는데 거기서 고치러 갈 수 없었고, 고치는 방법은 실행 오류 카드
안에만 있어 **한 번 실패해 봐야만** 알 수 있었다. `<button>`으로 바꿔
`SHOW_SETTINGS{section:"providers"}`를 보내고, `title`에 어느 프로파일·모델이 끊겼는지 적는다.

`role="alert"`을 뗐다 — 유지되는 상태 표시이지 잠깐 나타나는 통지가 아니고, 알림 역할이
붙어 있으면 접근성 트리에서 버튼이 아닌 것이 되어 누를 수 있다는 사실이 가려진다. 즉시
통지는 오류 카드(`aria-live="assertive"`)가 맡는다.

### 설정 복구 알림 (R19-4)

| 함수 · IPC | 파일 | 하는 일 |
| --- | --- | --- |
| `parseJsonObject` | `main/DesktopSettingsRepository.ts` | 맨 앞 BOM(U+FEFF) 한 글자를 벗기고 파싱한다. 중간의 U+FEFF는 정상적인 문자열 내용일 수 있어 건드리지 않는다 |
| `settingsRecovery()` | 〃 | 이번 실행에서 복구했는가. 사본을 **실제로 남긴 뒤에만** 세운다 — 사본이 없는데 "recovery/에 있습니다"라고 말하면 없는 파일을 찾아가게 만든다. user 스코프가 workspace보다 우선한다 |
| `ensureRecoveryDir()` | 〃 | 사본이 놓인 폴더. 경로를 아는 곳이 여기뿐이라 IpcRouter에 `userDataDir`을 새로 들려주지 않는다 |
| `app.getSettingsRecovery` | `main/IpcRouter.ts` | 복구 사실 조회. 정상이면 `null` |
| `app.revealSettingsRecovery` | 〃 | 그 폴더를 연다. **렌더러에서 경로를 받지 않는다** — `workspace.revealRoot`와 같은 판단 |

배너는 `App.tsx`가 안전 모드와 같은 자리에서 띄운다. 화면에는 파일 **이름만** 싣는다 —
경로에는 계정명이 들어간다(AGENTS.md §8.3.6). `role="status"`인 것은 안전 모드와 달리 이미
끝난 일이라서다: 사용자가 지금 무엇을 못 하는 상태가 아니다.

새 IPC 둘은 `ipc-wiring-contract`의 `MAIN_OWNED`에 사유와 함께 등재했다.

## provider 실패를 원인으로 가른다 — 두 갈래 추가 (20회차 R20-2·R20-3)

401은 전용 갈래로 잘 처리하면서, 없는 모델과 레이트리밋은 포괄 갈래로 떨어져 "모델 서버와
**통신하지 못해** 실행이 멈췄습니다 / 잠시 후 다시 요청하면 됩니다"라고 했다. 둘 다 통신은
됐고 서버가 정확히 답한 경우다 — 원인 원문은 `원인 자세히` 안에 정확히 들어 있었는데
진단에 쓰지 않았다.

| 원인 | 코드 | 재시도 | 하는 말 |
| --- | --- | --- | --- |
| `model_not_found` / `` model `…` does not exist `` | `RUN_PROVIDER_CONFIG` | 불가 | 이 프로필의 모델을 서버가 모릅니다 · '모델 찾기'로 다시 고르세요 |
| `429` / `rate limit` / `too many requests` | `RUN_PROVIDER_RATE_LIMIT` | 가능 | 요청 빈도 제한 · **설정을 고칠 것은 없습니다**, 기다렸다 다시 |

- **없는 모델을 404 상태코드로 잡지 않는다.** baseUrl 오타의 404(`/v1` 누락 등)도 같은
  코드라서, 그때 "모델 이름을 고치라"는 틀린 지시가 된다. 서버가 말한 **문구**로 좁혔다.
  기존 `requires a model`은 모델을 **지정하지 않은** 경우이고, 지정한 모델이 **없어진**
  경우(서버 교체·이름 변경 뒤 흔하다)는 어디에도 없었다.
- **레이트리밋을 `PROVIDER_CONFIG_FAILURES`에 넣지 않는다.** 그 갈래는 `retryable: false`에
  "설정을 고치기 전에는 같은 결과"라고 말하는데, 레이트리밋은 기다리면 풀리고 고칠 설정도
  없다. 두 조언이 정확히 반대라 전용 갈래를 만들었다.

### `retryable`을 엔진에게 묻는다 (R20-3)

카드가 보여주는 `retryable`이 `stopReason`만 보고 늘 `true`였다. 그래서 엔진이 재시도
불가로 분류하고 **실제로 재시도하지도 않은** 실패(없는 모델의 404 등)를 화면에서는 "잠시
후 다시 요청하면 됩니다"라고 권했다 — 앱이 스스로 소용없다고 판정한 일을 시킨 것이다.

새 통로를 만들지 않고 엔진과 **같은 함수**로 다시 판정한다
(`failureKindFromMessage` · `isRetryable` · `extractHttpStatus`). 셋 다 메시지에서
파생되므로 같은 입력에 같은 답이 나오고, 두 곳의 판단이 갈릴 여지가 없다. 원인을 모를
때는 예전대로 `true`다 — 모르는 것을 재시도 불가로 단정하면 될 일도 막는다.

검증은 `desktop/test/unit/run-stop-message.test.ts`에 있다. 401 갈래와 "원인을 모르면
예전 그대로"를 함께 고정해, 이미 잘 되던 것을 건드리지 않았음을 지킨다.

## 나중에 추가된 기본 프로필을 기존 설치에 넣는다 (2026-08-27)

`DEFAULT_PROFILES`는 `createDefaultSettings`가 쓰는 값이라 **첫 실행에만** 적용된다.
한 번이라도 프로필을 저장한 설치는 그 뒤로 자기 `profiles` 배열만 읽으므로, 새 릴리스가
기본 프로필을 추가해도 기존 사용자에게는 나타나지 않는다. 실측(2026-08-27): 사내
게이트웨이 `default-connect-api`가 새 설치에서는 보이는데 기존 설치 목록에는 없었다.

| 함수 | 파일 | 하는 일 |
| --- | --- | --- |
| `backfillMissingDefaultProfiles(input)` | `main/DesktopSettingsRepository.ts` | 저장된 `profiles`에 없는 `DEFAULT_PROFILES` 항목만 **뒤에** 붙인다. 기존 항목·`activeProfileId`는 건드리지 않는다 |
| `SETTINGS_MIGRATIONS[1]` | 〃 | 위 함수. 스키마 1 → 2 |

- **맨 뒤에 붙이는 이유**: `profiles[0]`은 `normalizeActiveProfileId`/`activeProfile`의
  폴백이다. 앞에 넣으면 활성 프로필을 고르지 못한 설치가 조용히 다른 endpoint로 옮겨 간다.
- **`activeProfileId`를 안 바꾸는 이유**: 추가는 "쓸 수 있게 하는 것"이고 "기본으로 쓰게
  하는 것"은 별개 결정이다(그 프로필을 기본값에 넣을 때 세운 기준과 같다).
- **저장된 목록이 없으면 하지 않는다**: 그때는 읽기 시점 기본값이 이미 전부를 준다.

대가: 사용자가 일부러 지운 기본 프로필도 이 한 번은 되살아난다. 스키마 버전으로 **딱 한 번**
도는 것이 완화책이다 — 매 부팅마다 채웠다면 지울 수 없는 프로필이 됐을 것이다.

## 실패한 실행에서 되돌아가기 (2026-08-28)

사용자 보고("home에서 명령 실패시에 재시작 하는 옵션이 없어")로 실측했더니 실패한 실행의
타임라인에 버튼이 0개였고 입력칸도 비어 있었다. 카드는 "잠시 후 다시 요청하면 됩니다"라고
말하면서 다시 요청할 수단을 주지 않았다. Cowork에는 이미 `재실행`이 있었다.

| 함수 · 자리 | 파일 | 하는 일 |
| --- | --- | --- |
| `activeMode` · `setActiveMode` | `state/AgentConversationContext.tsx` | **88회차 R87-A · 92회차 F91-1.** 대화가 고른 실행 모드를 방이 든다. **Home·Code 둘 다** 이 값을 쓴다 — 92회차 실측에서 Home 을 `계획만` 으로 두고 Code 로 옴기면 파일이 실제로 바뀌었다. 방마다 다른 것은 **고를 수 있는 목록**(`MODE_OPTIONS`)뿐이고, 지금 값이 그 목록에 없으면 `Composer` 가 비활성 옵션으로 **보여준다**(안 그리면 select 가 조용히 첫 항목을 보여 화면과 실제가 갈린다). Home 은 인사 화면(`HomeTab`)과 대화 화면(`HomeChat`)에서 서로 다른 컴포저를 마운트하므로 컴포저에 두면 첫 답이 오는 순간 `계획만` 이 `실행` 으로 되돌아간다(실측). `activeSkill` 과 같은 이유·같은 방식이고, 작업공간이 바뀌어도 초기화하지 않는다 — 모드는 폴더와 무관한 안전 설정이다. Code 탭은 prop 을 받지 않아 종전처럼 지역 상태를 쓴다(컴포저가 교체되지 않고, 선택지가 다섯 개라 Home 의 두 개짜리 값과 섞이면 안 된다) |
| `runModeByRun` | `state/AgentConversationContext.tsx` | 각 런의 실행 모드. `run.started`에서 프롬프트와 같은 자리에 적는다(대기열 런도 그 이벤트가 `mode`를 싣는다). 대화를 비우는 3곳에서 함께 비운다 |
| `onRerunFailed(prompt, mode)` | `chat/RunTimeline.tsx` | 실패한 런을 같은 프롬프트·**같은 모드**로 다시 보낸다 |
| `onEditFailed(prompt)` | 〃 | 문장을 입력칸으로 되돌린다 |
| `onRetry` / `onEdit` | `chat/ErrorCard.tsx` | 버튼 둘. 호출부가 주지 않으면 그리지 않는다 |
| `connect-composer-restore` 수신 | `chat/Composer.tsx` | 보이는 방의 입력칸에만 글을 넣는다(`active` 게이트) |

노출 조건이 두 버튼에서 다르다.

- **`다시 시도`**: 재시도 가능(`error.retryable`) **그리고** 그 런의 모드를 아는 경우에만.
  엔진이 "재시도해도 같은 결과"로 분류한 실패(예: `RUN_PROVIDER_CONFIG`)에 버튼을 띄우면
  카드가 바로 위에서 하는 말과 어긋난다(20회차 R20-3이 이 판정을 엔진에 맞춰 두었다).
- **`편집해서 다시`**: 항상. 설정을 고쳐야 하는 실패에도 사라진 문장은 되찾아야 한다.

**모드를 잃지 않는 것이 핵심이다.** `계획만`으로 보낸 것이 `자동 실행`으로 되돌아가면
사용자가 승인한 적 없는 파일 쓰기가 일어난다. 모드를 모르는 런에는 `다시 시도`를 주지
않는다 — 지어내느니 안 준다.

입력칸 복원은 새 prop을 뚫지 않고 `connect-context-ref-add`가 쓰던 window 이벤트 구조를 그대로
따랐다. `active` 게이트까지 같다 — 두 방이 다 마운트돼 있어 게이트가 없으면 보고 있지도
않은 방의 draft에 글이 들어간다(GUI_Plan 48 §4.5). 지금 쓰던 글은 덮지 않는다.

## 권한 카드 — 답한 뒤에도 남는다 · `항상 허용`이 켜지는 조건 (2026-08-28)

사용자 보고로 두 가지를 고쳤다.

**① 답하면 내용이 사라졌다.** `responded`가 되면 제목·설명·영향·심각도를 버리고 결정 한
줄만 그렸다. 이제 같은 내용을 두고 조작 줄만 결과 줄로 바꾼다. `role`은 `dialog` →
`region`(답을 기다리지 않는다), 높이 고정은 푼다(끌어 맞춘 높이는 결정하는 동안의 값이고
끝난 카드에 남으면 빈 상자가 된다), 버튼은 지운다.

**② `항상 허용`이 늘 막혀 있었다.**

| | 예전 | 지금 |
| --- | --- | --- |
| 조건 | `critical !== true && !!suggestedScope` | `critical !== true` **그리고 기억 가능한 범위가 있음** |
| 범위 없는 요청 | 늘 비활성 | `{ tool, workspaceOnly: true }`로 대체해 켠다 |
| 막힐 때 | 이유 없는 흐릿한 버튼 | `title`로 이유를 말한다 |

정책이 범위를 제안하지 않는 갈래가 여럿이다(네트워크·보호된 도구·readOnly 탐침·
careful/critical 레인·동결 범위). `ToolExecutor`와 VS Code 사이드바는 이미 대체 범위를
만들고 있었고 데스크톱만 없었다.

**열기만 하면 안 된다.** `respondApproval`은 범위가 없어도 "이번 실행만 허용"으로
물러서므로, 그대로 열면 `항상 허용`이 조용히 `한 번 허용`처럼 동작한다. 그래서
`TrustStore.remember`가 받아 줄 조건을 그대로 확인한다 — `critical`은 유지해 막고,
`bash`는 `commandPrefix`가 없으면 막는다(그 함수가 거부한다). 저장되는 `pending.scope`도
같은 대체값을 써야 한다 — 다르면 버튼만 열리고 기억은 안 된다.

## 전송 고지와 작업대 서랍 (21회차 R21-1·R21-3·R21-4)

| 함수 · 자리 | 파일 | 하는 일 |
| --- | --- | --- |
| `CoworkTransmissionCard` | `cowork/TaskThread.tsx` | `preview.classification`/`endpointLabel`/`transmissionItems` 를 읽는다. 예전에는 `endpointKind`/`host`/`textBlockCount`/`imageCount` 를 읽었는데 빌더가 그 넷을 만들지 않아 **늘 "로컬 · 텍스트 0건"** 이었다 |
| `endpointTarget(label)` | 〃 | `endpointLabel` 이 URL 이면 호스트만, 아니면 라벨 그대로. 둘 다 아니면 빈 문자열(호출부가 줄을 뺀다) |
| `describeCoworkItem` 의 `transmission` | 〃 | 안내가 카드와 **같은 값**으로 로컬·원격을 가린다 |
| `.cowork-tab__layout` | `styles/layout.css` | `position: relative` — 오버레이 서랍이 이 칸을 기준으로 놓여 상단바를 덮지 않는다 |

판단 기준:

- **`remote` 만 경고한다** — `StatusBar` 와 같은 기준. 두 곳이 달라지면 불일치가 되살아난다.
- **모르면 "로컬"이라고 하지 않는다** — `classification` 이 없으면 전용 문구와 경고 스타일.
  원래 결함이 "모르면 안전한 쪽으로 단정"이었다(AGENTS.md §8.3.6).
- **서랍은 픽셀로 내리지 않는다** — 상단바는 `flex-wrap` 이라 두 줄이 될 수 있다. 기준
  블록을 내리면 따라간다. 같은 칸의 `__splitter`·`visually-hidden` 은 오프셋이 `auto` 라
  기준이 바뀌어도 움직이지 않는다(실측 확인).

서랍이 **스레드를 덮는 것은 설계**이고(GUI_Plan 19 §3.2) 상단바를 덮는 것이 결함이었다.

## 종합 QA 수정 — 화면과 대화가 어긋나던 곳 (2026-09-30)

패키지 v1.6.42 를 실제로 구동해 찾은 결함의 수정이다. 변경 이력과 실측 수치는 `source-revision.md` (186). 여기에는
**다음 사람이 같은 실수를 하지 않도록** 각 표면의 규칙만 적는다.

| 표면 | 파일 | 규칙 |
|---|---|---|
| 대화 재개 | `AgentConversationContext.tsx` `resumeSession(sessionId, inWorkspaceId?)` | 사이드바 `RecentsList` 도 이 함수로 연다. 컨텍스트를 거치지 않고 BACKFILL 만 보내면 화면에 이전 대화가 남는다(`visibleRunIds`·`userMessageByRun` 이 컨텍스트 소유). 프로바이더 밖(시험·단독 렌더)에서만 옛 경로. 응답을 화면에 올리는 부분은 `loadResumed(target, sessionId, shouldApply?)` 로 나눴고 Code 탭 자동 재개(QA1029 P1)가 같은 것을 쓴다 |
| 활성 대화 보존 | `src/engine/runtime/Session.ts` `preserveActiveBeforeReplacing` | 다른 세션이 `latest.json` 을 대체하기 전에 **읽어서 확인하며** 보관한다. 실패하면 교체하지 않는다(`SESSION_ARCHIVE_FAILED`) |
| 답변 마크다운 | `tabs/code/chat/markdownSafe.ts` | 순수 함수. **모든 글자를 먼저 이스케이프**하고 자기가 내는 태그만 `<` 로 남긴다. 코드·링크를 자리표시자(NUL·SOH, 입력에서 제거)로 먼저 들어낸 뒤 강조를 돌린다. 강조는 좌우가 공백이 아닐 때만. 링크 라벨 300자·주소 2000자 상한(없으면 `[` 5만 개에 1.2초, `[a](http://x` 1만 2500번에 2.6초 — 둘 다 이차) |
| 답변 본문 CSS | `styles/components.css` `.assistant-message__prose` | 영역이 `white-space: pre-wrap` 이라 태그 사이에 개행을 넣지 않는다. 블록 간격은 `> * + *`(0,1,0)이 주므로 아래 규칙이 `margin` 단축 속성이나 `margin-top` 을 다시 쓰면 지워진다 — `prose-block-gap-rules.test.ts` 가 지킨다. 전역 `ul, ol { list-style: none }` 이라 기호는 이 영역에서 되돌린다 |
| 사이드바 높이 | `styles/layout.css` | 최근 대화가 그려질 때 그 뒤 스페이서는 `flex: none`. 둘 다 `flex: 1` 이면 남는 높이를 반씩 나눠 대화가 1.5줄에서 잘린다(`nav-recents-space-rule.test.ts`) |
| 밖에서 바뀐 파일 감지 | `main/WorkspaceFileWatcher.ts` | 해시는 **에이전트와 같은 규칙**: 감지한 인코딩으로 디코딩 → BOM 제거 → CRLF→LF (`tryDecodeTextFile`). 원본 바이트를 해시하면 CRLF·BOM·비 UTF-8 파일을 저장할 때마다 거짓 배너가 뜬다 |
| 저장 실패 문구 | `preload.ts` `CODED_METHODS` · `state/ipcErrorText.ts` `localizedSaveError` | `contextBridge` 는 Error 의 사용자 속성을 지운다 — 코드는 메시지 접두 `"CODE: msg"` 로만 건너온다. 메서드를 `CODED_METHODS` 에 등재해야 렌더러가 코드를 읽는다(계약 시험이 목록을 고정). 삭제된 파일 저장은 `FILE_MISSING` 으로 거절 |
| 첫 에이전트 호출 | `agent/hostFlags.ts` · `main/AgentProcessSupervisor.ts` · `agent/main.ts` | 패키지 빌드(`RunAsNode` 퓨즈 꺼짐)에서 `spawnSync(process.execPath, ["-e", …])` 는 앱 사본을 띄운다. main 의 프로브 스위치는 에이전트 프로세스에 닿지 않으므로 fork 인자 `--connect-packaged=1/0` 로 알린다 |
| Windows 슬래시 스위치 | `src/engine/tools/impls/Bash/BashValidation.ts` | `cmd /c`·`dir /b`·`robocopy /mir` 의 `/x` 는 경로가 아니다. **알려진 명령의 스위치 모양 토큰만** `referencesOutsideWorkspace` 에서 뺀다. 이 분류기가 실행 모드의 유일한 방어선이라 예외는 좁게 둔다: 스위치의 `:값`(`/log:C:\out.log`)은 경로로 계속 검사, 명령 경계는 줄바꿈·단어에 붙은 세미콜론·앰퍼샌드·파이프까지, `cmd /c "…"` 본문은 `sh -c` 처럼 읽는다. 첫 판이 이 셋을 놓쳐 독립 검토가 잡았다(`source-revision.md` 186) |

**규칙을 읽는 것만으로는 잡히지 않은 결함** — 이번에 실제 화면에서만 나온 둘: 블록 간격 특이도(`ul { margin: 0 }` 가 형제 간격을
이김), 스페이서 이중 `flex: 1`. 둘 다 CSS 를 읽으면 맞아 보인다. 화면 결함은 **계산된 값**(`getComputedStyle`,
`getBoundingClientRect`)으로 재고, 그 규칙이 사라지지 않게 하는 시험은 CSS 텍스트를 읽는 단위 시험으로 둔다.

## 끊긴 실행 알림 · 정수 설정 · 설정 행 제목 (2026-10-01)

(186)에서 남긴 두 건의 구현이다. 변경 이력과 실측 수치는 `source-revision.md` (187). 여기에는 **다음 사람이 어기기 쉬운 규칙**만 적는다.

| 표면 | 파일 | 규칙 |
|---|---|---|
| 진행 중 기록 | `agent/inflightRun.ts` | 작업공간 안 `.connect-code/inflight-run.json` 한 곳. 경로는 루트에서만 만들고 호출자가 이름을 고르지 못한다. 쓰기는 원자적이고 **던지지 않고 오래 붙잡지 않는다**(2초 마감 — 넘기면 `false`, 늦게 끝난 쓰기는 거둔다. 느린 파일 시스템이 런 시작을 붙잡으면 안 된다). 지울 때는 연쇄 id 를 본다 — 늦게 끝난 옛 런이 새 런의 기록을 지우면 그 런이 죽었을 때 신호가 없다. 읽을 때 `lstat` 로 일반 파일·256KiB 이하만, 모양·길이·7일 TTL 을 다시 검사하고 **미래 시각은 시계 오차 5분까지만** 받는다(작업공간 안 파일이라 저장소가 올려 둘 수도 있고, 내용이 화면에 간다 — 나이가 음수면 TTL 을 영원히 통과한다). 담는 것은 **사용자가 보낸 글뿐**이다 — 첨부·컨텍스트 본문은 `prompt` 쪽이다 |
| 기록을 쓰는 자리 | `DesktopAgentRuntime.startCodeRunAdmitted` · `runCodeTurns` | 던질 수 있는 일이 모두 끝난 **런 시작 직전**에 쓴다 — 위에서 던지면 런은 시작되지 않는데 기록만 남아 거짓 알림이 난다. **그 턴의 세션이 저장되면** 런 id 로 거른 삭제를 한다(`executeRuntime`) — 연쇄 끝(`.finally`)까지 두면 그 사이에 돌아오거나 종료한 사람이 끝난 런에 "끊겼습니다" 를 듣는다. `.finally` 는 그물로 남는다(완료·실패·취소·예외). 대기열의 다음 턴은 같은 연쇄 id 로 런 id·메시지만 바꾼다 |
| 프로세스 손실 신호 | `main/AgentProcessSupervisor.ts` `announceProcessLost` | 크래시 · 무응답 재시작 · 수동 재시작이 같은 `agent.status: process-lost` 를 낸다. 뒤 둘은 세대를 올려 옛 프로세스의 exit 를 무시하므로 **신호가 아예 없었다.** 정상 종료(`stop()`)는 신호가 아니다 — 앱이 닫히는 중이고, 이때 기록을 지우면 다음 기동의 알림이 사라진다 |
| 끝나지 못한 런 | `main/ActiveRunTracker.ts` | 코드·홈 런(`run.started` 의 `purpose`)만 센다 — Cowork 의 `run.*` 은 자기 경로가 있다. 합성한 `run.failed`(`AGENT_CRASHED`, 수동 재시작은 `AGENT_RESTARTED`)는 `LostRunQueue` 가 **새 에이전트가 준비된 뒤**(안전 한도 5초)에 내보내고, 그 사이 진짜 종료 이벤트가 오면 뺀다(POSIX 에서 옛 에이전트가 취소를 낼 수 있다): 죽어 있을 때 내보내면 런이 끝나는 순간 다시 읽는 최근 대화 목록이 죽은 에이전트에 닿아 사이드바에 "목록을 불러오지 못했습니다" 가 남는다(실기에서 나왔다) |
| 알림 | `components/InterruptedRunNotice.tsx` · `App.tsx` | 설정 복구 배너와 같은 자리. 되찾기는 컴포저가 이미 듣는 `connect-composer-restore` 로 하고 **자동 재전송은 하지 않는다**(끊긴 런이 이미 파일을 바꿨을 수 있다). 그 이벤트는 지금 쓰던 글을 덮지 않는다. 글을 **보낸 방**(`surface`)으로 먼저 옮기고 그 방의 컴포저가 듣기 시작한 뒤 보낸다(그 이벤트는 보이는 방만 받는다). 조회 실패는 삼키고, 작업공간이 바뀌면 늦게 온 옛 대답을 버린다. 브리지가 메서드를 모르면 `Promise.resolve().then` 이 동기 TypeError 를 삼킨다 |
| IPC | `workspace.getInterruptedRun` · `workspace.dismissInterruptedRun` | main 소유(계약 시험 `MAIN_OWNED`). 렌더러는 workspaceId 만 보낸다. 판단은 `main/interruptedRun.ts`(시험): **신뢰하지 않는 작업공간은 읽지도 지우지도 않고**(기록은 `code.startRun` 만 쓰고 그것은 신뢰를 요구한다 — 저장소가 심어 둔 파일은 우리 것이 아니다), 지금 진행 중인 런이 있는 작업공간에서도 알리지도 지우지도 않는다 |
| 정수 설정 | `package.json` `contributes.configuration` · `settingsRegistry.generated.ts` | 정수인 숫자 설정은 `"type": "integer"` 로 **선언**한다(생성기가 `descriptor.integer` 로 옮긴다). 검증·입력칸은 그 플래그를 이미 읽는다. 기본값·경계가 모두 정수인 숫자 설정이 선언 없이 나가면 `integer-settings.test.ts` 가 막는다 — 소수가 맞으면 근거와 함께 그 시험의 허용 목록에 넣는다 |
| 정수 읽기 | `settingsRegistry.ts` `coerceIntegerRead` · `Settings.load` · `FileSettingsSource` | 이미 저장된 소수는 가장 가까운 정수로 읽는다(정수로 선언된 키의 유한한 비정수 숫자만 — 그 밖의 값은 모든 키에서 그대로, 전수 시험). 설정 **파일**은 레지스트리가 아는 키의 잘못된 값을 던지지만 새 정수 규칙이 옛 파일을 깨면 안 되므로 소수만 문제인 값은 정수로 읽는다. 읽은 값이 범위를 벗어나면 예전처럼 던진다. **0 과 1 사이의 양수는 1 로 읽는다** — 0 이 "끔" 인 설정(보존 일수·최대 출력 토큰·여러 시간 제한)이 조용히 꺼지면 안 된다. 가져오기·`updateMany` 같은 **쓰기**는 소수를 거절한다(읽기는 옛 파일에 관대, 쓰기는 명시적이라 이유와 함께 거절) |
| 숫자 칸 | `settings/SettingControl.tsx` `NumberControl` | 받지 않은 이유를 `role="alert"` 로 말한다. **고치지 않은 값은 검사하지 않는다**(저장돼 있던 `1.5` 를 보여 주는 칸에 들어갔다 나오기만 해도 오류가 뜨면 안 된다). 되돌리는 동작은 그대로이고 입력칸은 `.setting-row__control` 의 **직계 자식**으로 남는다(CSS 가 직계 선택자다) |
| 행 제목 | `i18n/settingLabels.ts` · `settings/settingTitle.ts` | basic 단계(레지스트리 화면에 나오는 것)는 `setting.label.<키>` 한/영 제목이 **있어야 한다**(시험). 나머지는 키를 가공한다. 번역 표에 키가 없으면 `translate` 가 키를 돌려주는 약속을 "제목이 없다" 판정에 쓴다 — 별도 존재 목록을 두면 표와 갈라진다. 칸의 이름은 `aria-labelledby`(제목)이고 원시 키는 보이는 채로 남는다 |

**실기에서만 나온 것**: 합성한 실패를 에이전트가 죽어 있는 동안 내보낸 것. 단위 시험은 이벤트 순서만 보므로 통과했고, 사이드바의 오류 문구는 패키지 앱을 직접 봐서 잡혔다.

## 종합 QA 2026-10-22 후속 — 데스크톱 (D-BUG-001 · 002 · 003 · 004 · 006)

v1.6.49 포장본 QA 의 결함 수정이다. 변경 이력과 실측은 `source-revision.md` 맨 위 항목. 여기에는 **다음 사람이 어기기 쉬운 규칙**만 적는다.

| 표면 | 파일 | 규칙 |
|---|---|---|
| 다중 편집 워커 경로 | `src/engine/runtime/SubagentRunner.ts` `resolveCliPath` · `main/codeCapabilities.ts` `isCliWorkerAvailable` · `agent/DesktopAgentRuntime.ts` (multi-edit 검사) | 워커 진입점은 **호스트 자신**(argv[1] 이 cli) 또는 **사용자의 명시**(`CONNECT_CODE_CLI_PATH`)에서만 온다. 작업 디렉터리에서 추측하지 않는다 — `<cwd>/out/cli.js` 폴백이 클론한 저장소의 코드를 승인 없이 `run … --yes` 로 실행했다(D-BUG-001, S1). 찾지 못하면 `undefined` 이고 진단(`multiEditWorkerAvailable`)과 실행 시점 검사가 같은 해석 함수와 **같은 가용성 판정**(`isCliWorkerAvailable` — 2026-10-22 후속에서 실행 검사의 `existsSync` 를 바꿨다: 폴더면 런이 시작된 뒤 엔진에서 막혔다)을 쓴다. 진입점은 **일반 파일**이어야 한다(`statSync().isFile()`) — 포장본 main 의 argv[1] 은 사용자가 연 폴더일 수 있고 `my-cli` 처럼 cli 로 끝나면 해석 결과가 그 폴더가 된다(`node <폴더>` 는 그 폴더의 main 을 실행). 포장본은 `cli.js` 를 담지 않으므로 "(이 설치본에서 사용 불가)" 가 정상이다 |
| 다시 로드 경로 | `main/AppWindow.ts` `productionMenuTemplate` · `reloadShortcutFor` | 운영 빌드는 앱 메뉴를 **reload · forceReload · toggleDevTools 를 뺀 같은 모양**으로 세운다(File · Edit · View[확대 · 축소 · 원래대로 · 전체 화면] · Window, macOS 는 앱 메뉴 추가, Help 는 뺌). 확대 가속기는 기본 메뉴의 **역할**에 기대고 있으므로(BUG-045) 같은 역할을 둔다. DevTools 가 열리면 바로 닫는다(`devtools-opened`) — 그 안의 Ctrl+R 은 본 창의 `before-input-event` 를 지나지 않는다. 그 위에 Ctrl/Cmd+R · Ctrl/Cmd+Shift+R 은 그 키 한 번만 메뉴 가속기를 끄고(`setIgnoreMenuShortcuts`, 두 겹) 페이지에는 그대로 보낸다 — 앱 입력칸이 그 키로 하던 일을 바꾸지 않는다(터미널도 원시 TTY 가 아니라 `<input>` 이다). F5 계열은 막는데, 기본 메뉴의 가속기가 아니라(그것은 CmdOrCtrl+R 뿐) 실익은 작고 앱이 쓰지 않는 키라서 둔 것이다. "저장 안 된 편집이 있으면 확인"(beforeunload · `will-prevent-unload`)은 넣지 않았다 — dirty 상태를 렌더러에서 왕복시켜야 하고 그 경로가 어긋나면 다시 조용히 잃는다(D-BUG-002). 남는 다시 로드는 렌더러 충돌 복구(`render-process-gone`)뿐이다. 개발 모드는 기본 메뉴 · DevTools · 단축키 그대로다. macOS 의 Cmd+R · 메뉴는 실기기로 확인하지 못했다(미검증) |
| 실행 중 끼어든 메시지 | `renderer/tabs/code/chat/RunTimeline.tsx` `flattenEvents` | `run.queue.updated(injected)` 는 에이전트가 **받은** 시점이다. 엔진은 provider 사건 하나를 처리한 뒤 넣는데(`drainSteer`), 그 사건은 글이 아닐 수도 있다(activity · usage · message-stop · reasoning). 그래서 **정확한 경계**를 쓴다(2026-10-22 QA 후속, G-5(a)): 엔진이 넣는 순간의 상태 사건(`boundary: "steering-injected"`, `ConversationRuntime.STEERING_INJECTED_BOUNDARY` — `updateKey` 가 아니다: 그 키를 달았더니 CLI TTY 가 제자리 갱신 줄로 그려 앞뒤 상태 줄을 이어 붙이고 VS Code 웹뷰가 다음 사건에서 그 카드를 지웠다, review19 M-2)을 에이전트 `forwardRuntimeEvent` 가 `run.queue.updated(applied)` 로 옮기고, 받은 시점의 `injected` 에는 `boundary: "engine"` 을 단다. 렌더러는 이 표시가 있으면 `applied` 에서만 앞 답을 닫는다 — 그 앞까지 흐른 글이 앞 답이고, 흐르던 중이면 "중단됨" 이다. 표시가 없는 사건(옛 기록)에는 종전 근사(받은 뒤 첫 글 조각을 앞 답에 붙임 · 도구 완료 뒤)를 쓴다. 흐르던 글이 없으면(근사) 바로, 엔진이 넣기 전에 끝나면 끝에 세운다(D-BUG-003). 14회차 표(위)의 `injected` 행은 그대로이고 **자리**만 바뀌었다 |
| 외부 변경 배너 | `renderer/tabs/code/editor/EditorArea.tsx` `noticeAfterRebase` | [디스크 버전으로 다시 읽기] 는 진행 중인 저장을 **먼저 기다리고**, 읽는 사이 새 저장이 시작됐으면 다시 읽는다(상한 3회) — 저장 전 내용을 들고 와 방금 저장한 편집을 덮던 경합(출시 판정 review20-final). 저장이 성공하면 탭의 기준이 저장 시작 때 그대로일 때만, **저장 중에 더 친 글자가 있어도** 기준 해시를 `saved.newHash` 로 옮기고 dirty 만 남긴다 — 옮기지 않으면 자기 저장이 외부 변경 배너로 뜨고 다음 저장이 CAS 에서 거부되며, 그 배너를 믿고 다시 읽으면 친 글자를 잃었다(독립 검토 review18-ui). 기준 해시를 디스크에서 다시 세우는 모든 길(다시 읽기 · 저장 성공 · 인코딩 다시 열기 · 깨끗한 탭 다시 열기)은 그 전에 받은 `externalChange` 를 지운다 — 남으면 [내 편집 유지] 가 낡은 해시를 저장 기준으로 삼아 저장이 영원히 거부됐다(D-BUG-004). 작업 중 **새 알림**이 왔으면(객체가 바뀌고 해시도 다르면) 그것은 남긴다. 거부된 저장은 알림을 지우지 않는다 |
| 되돌리기 막힘 | `renderer/tabs/code/chat/UndoButton.tsx` `completedOrThrow` · `RunResultCard.tsx` · `agent/DesktopAgentRuntime.ts` `restoreRun` · `notRestoredReasonCode` | 엔진의 `applyRestore` 가 계획 뒤에 `blocked` 를 주면(블롭 없음 → `UNDO_UNCAPTURED`, 작업공간 밖을 가리키는 링크 → `UNDO_BLOCKED`) 성공으로 돌려주지 않는다. 화면은 `UNDO_BLOCKED` 를 자기 언어 문장(`home.result.undoBlocked`)으로 말한다. 결과 카드는 결과가 **완료**일 때만 "전체 되돌림" · 단계 상태를 바꾼다(단추와 같은 `completedOrThrow`). 되돌리지 못한 이유 코드는 엔진에 구조화 필드가 없어 문장을 읽는다 — `not-restored-reason-code.test.ts` 가 엔진 소스의 문장 표로 고정한다 |
| 연결 상태 | `renderer/state/AppContext.tsx` `providerAfterRunOutcome` · `runOutcomeForProvider` · `agent/agentRunShared.ts` `runStopError` | 연결 상태를 바꾸는 측정은 둘이다: 연결 검사(`SET_PROVIDER`, 전체를 새로 씀)와 끝난 실행(`PROVIDER_RUN_OUTCOME`). 성공 → `true`, 401/403 실패(에이전트가 `error.authRejected: true` 를 싣는다) → `"authRejected"`, 그 밖의 실패 · 중단 → 그대로. 렌더러는 번역된 문장을 다시 읽지 않는다(D-BUG-006). 대화 컨텍스트(`AgentConversationContext`)가 `run.started` 의 `profileId`(에이전트가 실제로 쓴 프로필 — 2026-10-22 후속, 없으면 그때 본 활성 프로필)를 실행별로 기억해 끝 사건과 함께 보내고, 리듀서는 **그 프로필이 지금 프로필과 같을 때만** 반영한다(실행 중 TitleBar 전환으로 A 의 결과가 B 를 칠하지 않게). 재생된 사건(`useEventReplay` 의 `replayed`)과 시작을 보지 못한 실행의 끝은 연결 상태를 바꾸지 않는다 — 옛 실패가 방금 끝난 부팅 검사를 덮지 않게. Cowork 실행은 이 길을 지나지 않는다 |
| 계획 멈춤 손잡이 | `agent/DesktopAgentRuntime.ts` `planPhaseCommandsOf(phases, recovery)` · `renderer/tabs/code/chat/RunTimeline.tsx` (ErrorCard 배선) | 엔진이 실은 `recovery`(`PendingGate.planRecoveryOf` — VS Code · CLI status 와 같은 표)만 쓴다: `resume` → [이 단계 이어서], `approve` → [그대로 승인]. 진척 없는 반복 상한 멈춤도 [이 단계 이어서] 를 받고, 변경 뒤 · 승인 대기 멈춤은 [그대로 승인] 만 받는다(카드의 `approveCommand` 는 이제 `resumeCommand` 없이도 실린다). id 는 `\S{1,64}` 모양일 때만 명령으로 만든다. `recovery` 가 없는 옛 사건만 예전 판정(`budgetExhausted` 단계 · 승인 대기 있으면 없음)(2026-10-22 후속, D-BUG-005) |
| 되돌리기 부분 복원 | `agent/DesktopAgentRuntime.ts` `restoreRun` · `notRestoredReasonCode` · `renderer/tabs/code/chat/UndoButton.tsx` `notRestoredText` | 담지 못한 파일**만** 막고 있고(충돌 0) 되돌릴 것이 있으면 `applyRestore(plan, session, false, { partial: true })` 로 나머지를 되돌리고 `notRestored: [{ path, reason }]` 를 돌려준다. `reason` 은 엔진 문장이 아니라 코드(`too-large` · `budget` · `unreadable` · `unknown-after` · `interrupted` · `unverifiable` · `other`) — 화면이 `home.result.notRestored*` 로 말한다("되돌리지 못한 파일 N개: 경로 (이유)"). 충돌은 여전히 `UNDO_CONFLICT` 로 아무것도 덮지 않고, 되돌릴 것이 하나도 없으면 `UNDO_UNCAPTURED`. force 는 노출하지 않는다(2026-10-22 후속, G-5(b)). **막힘은 성공이 아니다(review19 M-1)**: 부분 복원 조건은 "확인 불가가 아닌 write/delete 대상이 1개 이상"(대화만 되돌릴 수 있는 경우는 넣지 않는다)이고, 엔진이 그래도 `status: "blocked"` 를 돌려주면 `restoreRun` 이 `UNDO_UNCAPTURED`(못 한 파일 목록) · `UNDO_BLOCKED` 로 던진다. `UndoButton` 도 `status` 가 `completed` 가 아니면 완료로 그리지 않는다(`completedOrThrow` — [다시 적용] · `onDone` 없음). 부분 복원에서 대화도 되돌렸으면(`sessionRestored`) "대화는 실행 전으로 되돌렸지만 위 파일들은 실행 뒤 내용 그대로" 를 덧붙인다(review19 L-8, CLI 경고 줄과 같은 사실). 되감기(`updateById`)는 저장된 `writeFreshness` 도 지운다(L-3) |
| 실행 전·후 비교의 사유 | `agent/runFileDiff.ts` `describeDiffSide(…, readBlobInfo)` · `renderer/tabs/code/panels/RunFileDiffViewer.tsx` | `RunUndoStore.readBlob` 은 NUL · 비UTF-8(CP949 등) 블롭에 `undefined` 를 준다(C-BUG-001). 그때 `readBlobInfo` 가 블롭이 있고 `nonText` 면 `reason: "non-text"`("텍스트로 보여 줄 수 없음 — 되돌리기는 된다"), 없으면 `uncaptured`("담지 못함" — 크기 제한 · 읽기 실패 · 기록 정리). 예전 문구 "(이진 파일이거나 크기 제한)" 은 담겨 있는 파일까지 담지 못했다고 말했다(2026-10-22 후속, G-5(b)) |

## Plan 167 후속 — 게이지 분모 `run.context` · 압축 앵커를 사람 턴으로 세지 않기 (2026-10-23)

### 게이지 분모는 엔진이 알린 창이다 (F-12)

**문제**: 에이전트가 엔진의 `contextWindow` 이벤트를 버렸고(`DesktopAgentRuntime.forwardRuntimeEvent` 의 `switch` 에 갈래가 없었다), 게이지는 프로필의 `contextTokens` 를 따로 읽어 분모로 썼다. 압축이 도는 창(`resolveWindow` — 모델별 선언 · 서버가 알린 값 · 학습값)과 다른 값이라 화면의 %와 압축 시점이 어긋났다.

**흐름**: 엔진 `contextWindow`(`maxTokens` = 압축 판단과 같은 창, `windowSource`, `windowState`) → `DesktopAgentRuntime` 의 `case "contextWindow"` 가 `maxTokens` 가 양수일 때만 `run.context { runId, maxTokens, windowSource?, windowState?, estimatedTokens?, profileId?, model?, serverProbeOff? }` 로 내보낸다(창 없는 이벤트는 분모를 바꾸지 않으므로 보내지 않는다). 독립 리뷰로 더해진 세 필드(M-11 · L-13(3)): `profileId` · `model` 은 이 창을 쓴 실행의 활성 프로필 · 모델(데스크톱 실행에는 요청별 모델 덮어쓰기가 없어 활성 프로필의 모델이 그 실행의 모델이다), `serverProbeOff` 는 **서버 계측이 꺼진 openai-compat 실행일 때만** `true` 로 싣는다(`runIdentity` 가 run 시작 때 만든다). 이벤트 형식은 코어 `RunContextEvent`(`src/application/contracts/events.ts`)와 데스크톱 `IpcEventType` 의 `run.context`(`desktop/src/ipc/events.ts`)다.

**렌더러**:
- `EventReducer`: `UiRunState.runContextByRun?: Record<runId, RunContextWindow>`. `run.context` 는 런마다 마지막 값을 남기고 **런이 끝나도 지우지 않는다**(다음 입력을 쓰는 동안의 게이지가 바로 이 값을 써야 하므로). `maxTokens` 가 숫자가 아니거나 0 이하이거나 `runId` 가 없으면 담지 않는다. `RESET`(작업공간 바뀜)이면 비운다. 맵은 **최근 50개 런**(`MAX_RUN_CONTEXT_ENTRIES`)까지만 둔다 — 갱신된 런을 지우고 다시 넣어 뒤로 보내고, 넘치면 가장 오래 갱신되지 않은 앞쪽부터 버린다(독립 리뷰 L-13(5)). 담는 값에는 이벤트의 `profileId` · `model` · `serverProbeOff` 가 포함된다. `latestRunContext(state, runIds)` 는 그 대화로 보이는 런들(오래된 것부터)을 뒤에서부터 훑어 값을 낸 첫 런의 창을 돌려준다.
- `AgentConversationProvider`: `runContext = runContextForProvider(latestRunContext(runState, visibleRunIds[+ activeRunId]), 활성 프로필·모델)`(도는 런이 아직 목록에 오르기 전이어도 본다). `runContextForProvider(context, provider)`(독립 리뷰 M-11)는 이벤트의 `profileId` 나 `model` 이 지금 활성 프로필 · 모델과 **다르면 `undefined`** 를 돌려 게이지가 프로필 값으로 물러나게 한다 — 프로필 · 모델을 바꾼 뒤 이전 모델의 창을 분모로 보이지 않게(VSIX 웹뷰는 프로필이 바뀌면 지운다). 사건이나 화면이 그 값을 모르면(옛 사건 · 프로필을 아직 읽지 못한 화면) 종전대로 쓴다. 새 대화 · 다른 대화로 바꾸면 런 목록이 비어 `null` 이 된다.
- 컴포저 셋(Code `AgentChat`, Home 대화 `HomeChat`, Home 빈 화면 `HomeTab`)이 같은 `conversation.runContext` 를 `Composer` 의 `runContext` prop 으로 넘긴다 — 한쪽만 고치지 않는다.
- `Composer`: 분모 `gaugeWindowTokens = runContext.maxTokens > 0 ? runContext.maxTokens : contextWindowTokens`(프로필 값). 툴팁(`title`)은 `runContext` 가 있으면 `windowState === "unknown"` 일 때 `chat.gauge.windowUnknown`(`runContext.serverProbeOff` 이면 `chat.gauge.windowUnknownProbeOff` — "계측을 켜세요" 는 계측이 꺼진 openai-compat 일 때만 말한다, 독립 리뷰 L-13(3)), 아니면 출처 라벨(`chat.gauge.source.profileDeclared` · `profileModelDeclared` · `serverReported` · `adaptiveLearned` · `configuredCeiling`), 이벤트가 없고 프로필 값만 있으면 `chat.gauge.source.profile`("아직 실행 전")이다. 창을 모를 때(`unknown`)는 `aria-label` 에도 같은 문구가 붙고 `.composer__gauge-hint` 줄이 보인다. **분자**(독립 리뷰 M-12)는 이 대화의 최근 `run.context.estimatedTokens`(압축 판단과 같은 대화 추정 — 같은 대화 · 같은 프로필 · 모델의 값만 온다)에 입력 초안 추정(`draftTokens` — 입력 글 + 첨부 + 스킬 본문)을 **더한 값**이다. 이벤트가 없거나 추정이 없으면 종전대로 초안만이다 — 초안만 세면 게이지 %가 압축 시점을 말하지 못했다. **실행 전 분모는 아직 프로필 값이다**: 데스크톱 `provider` 상태의 `contextTokens` 를 `resolveWindow` 로 맞추려면 provider-profiles IPC 계약을 바꿔야 해 미반영이고, 실행이 시작되면 `run.context` 가 정확한 값을 준다. 문구는 `strings.ts` ko/en 쌍이다(`i18n-parity` 가 지킨다).
- `scripts/runtime-event-coverage-baseline.json` 의 `hosts.desktop.unhandled` 에서 `contextWindow` 를 뺐다(이제 전달한다). `usage` 의 사유는 "게이지 분모는 `contextWindow` → `run.context` 로 받는다. 분자는 초안 추정이라 이 이벤트를 쓰지 않는다" 로 바꿨다.

### 압축 앵커는 사람 턴이 아니다 (F-07)

압축은 cold 구간으로 밀린 사용자 요청을 `user` 턴(첫 앵커 `ANCHOR_PREFIX`, 마지막 앵커 `LATEST_ANCHOR_PREFIX`)으로 다시 넣는다. 합성 표식이 없어서 다시 열면 같은 질문의 말풍선이 하나 더 생겼다.
- `CodeAgentService.isHumanTurn(message)` 는 엔진 `isRealUserTurn` 하나다(합성 턴 · 훅 문맥 · 계획 단계 프롬프트 · 압축 앵커가 아니고 빈 글이 아님). `visibleTranscript` 는 `role !== "user" || isRealUserTurn(message)` 로 걸러 `memory` 카드는 그대로 남기고 **압축 앵커는 머리말을 벗긴 원문의 `role: "anchor"` 항목**으로 바꿔 싣는다(독립 리뷰 M-13 — 압축으로 사라진 요청의 유일한 사본이라 숨기지 않는다. 사람 턴 판정 · 되감기 매칭 제외는 그대로이고, V-51 의 "user 말풍선 0" 단언도 유지된다), `lastHumanTurnIndex` · 되감기 매칭이 같은 판정을 쓴다. 되감기 매칭이 `ANCHOR_PREFIX` 를 따로 거르던 줄은 없어졌다(`isHumanTurn` 이 두 앵커를 함께 거른다).
- 기억 옮기기(`sessionMemoryTransfer.ts`)만 예외다. 압축 뒤 꼬리에 사람 턴이 없으면(자율 루프 뒤에 흔하다) 앵커가 그 요청의 유일한 사본이므로 `memorySourceTurns(messages)` 가 앵커를 **머리말을 벗긴 사용자 요청 한 건**(`compactionAnchorOriginal`)으로 소스에 싣는다 — 첫 · 마지막 앵커의 원문이 같으면 한 번만. `extractiveMemory` · `buildSummaryPrompt` 가 이 소스를 쓰고, `hasMemorySourceRequest(messages)` 가 `MEMORY_SOURCE_EMPTY` 판정을 대신한다(종전: `lastHumanTurnIndex(record.messages) < 0`). 앵커가 아닌 합성 턴은 계속 소스에서 빠진다.
- **"압축 전 요청" 카드**: `anchor` 항목은 `EventReducer` 의 타임라인 메시지 역할에 `"anchor"` 가 더해졌고(`code.resumeSession` 응답 · `desktopApi` 타입 포함), `RunTimeline` 이 옮겨 온 기억(`memory`)과 같은 접힌 카드(`details.memory-card`, 라벨 `timeline.anchor.label` — ko "압축 전 요청" / en "Request before compaction", 요약 줄은 첫 줄 80자)로 그린다. 시험은 `desktop/test/unit/qa167-review-desktop-run-context.test.ts` · `desktop/test/component/qa167-review-gauge-anchor.test.tsx`. **VSIX/CLI 는 앵커 숨김 그대로(카드 미반영)**다.

### F-13 결론 — 데스크톱과 VSIX/CLI 의 대화 파일은 기본 경로로는 같은 파일이 되지 않는다

데스크톱 대화 파일은 `<작업공간>/.connect-code/desktop-sessions/latest.json` 고정이다(`CodeAgentService.sessionStoreFor`, 설정 `sessions.path` 를 읽지 않는다). VSIX/CLI 의 기본은 `~/.connect-code/sessions/latest.json`(홈에 없으면 `<작업공간>/.connect-code/sessions/latest.json`)이다. 그래서 기본 경로에서는 두 파일이 갈리고, 데스크톱 run 에 `RunAdmissionCoordinator` lease 를 배선하지 않았다(구현 작업자 보고: 에이전트 프로세스 재시작 때 자기 lease 가 남아 최대 30초 막히는 회귀가 생기기 때문). **남은 위험**: 사용자가 VSIX/CLI 의 `--session` · `sessions.path` 에 데스크톱 파일을 명시로 주면 같은 파일이 되고, 그때 VSIX/CLI 끼리는 lease 로 막지만 데스크톱은 lease 를 보지 않아 last-writer-wins 가 가능하다. 시험 `desktop/test/unit/qa167-f13-session-path-separation.test.ts`(임시 홈 · 임시 작업공간만 쓴다).

### 송신 전 예산 게이트가 데스크톱에 닿는 곳 (Plan 167 F-01 · F-03, 2026-10-23)

- **`output-cap` 상태**: `DesktopAgentRuntime` 의 `FORWARDED_STATUS_KEYS` 에 `output-cap` 을 더했다 — 빠지면 게이트가 응답 한도를 줄였다는 줄이 데스크톱에서만 사라진다(`context-compaction` 과 같은 부류). 렌더러는 기록으로 남길 키(`RECORDED_STATUS_KEYS`)에도 `output-cap` 을 넣었다(`RunTimeline.tsx` · `TaskThread.tsx` — 두 파일의 값이 같아야 하는 기존 규칙). 답이 짧게 끝난 이유를 런이 끝난 뒤에도 읽을 수 있게 하기 위해서다.
- **종료 카드**: 게이트가 막으면 에이전트의 `runStopError` 가 코어 `describeRunStop` 의 `CONTEXT_BUDGET_EXCEEDED` 문장(코드 포함)을 실패 사건에 싣는다. Cowork `TaskThread` 는 이 코드도 `RUN_*` 처럼 "실패 순간의 언어로 만든 실행 멈춤 문장" 으로 보고(`stale` 판정) 화면 언어가 다르면 `cowork.runStop.CONTEXT_BUDGET_EXCEEDED` 로 다시 쓴다. `RunTimeline` 의 다시 연 대화 안내는 `context_budget_exceeded` 에 `timeline.restored.contextBudgetExceeded` 를 쓴다. 새 문구는 `strings.ts` ko/en 쌍이다(`i18n-parity` 가 지킨다).

## 컨텍스트 저장소가 데스크톱에 닿는 곳 (Plan 168, 2026-10-23)

- **여는 프로세스는 에이전트뿐이다.** `DesktopAgentRuntime` 이 `createRuntimeEnvironment` 와 두 슬래시 문맥에 `workspaceExplicit: true` · `contextStoreHost: { host: "desktop" }` 를 넘긴다. main 프로세스는 `node:sqlite` 를 부르지 않는다. 설정이 꺼져 있으면(기본) 손잡이 자체가 없고 아무 파일도 만들지 않는다. 앱 런타임에 `node:sqlite` 가 없으면 상태 문구가 "이 앱의 런타임(Node x)에서는 사용할 수 없습니다" 로 나간다.
- **번들 경계**: `desktop/vite.main.config.ts` 의 외부 모듈 판정에 `moduleId === "node:sqlite"` 를 명시했고(`builtinModules` 에 기대지 않는다), `desktop/scripts/verify-main-externals.mjs` 가 `node:sqlite` 를 이름으로 허용한다. 엔진은 `SqliteDriver.ts` 한 파일에서만 지연 `require` 한다(시험 `qa168-main-externals-sqlite`). 실제 빌드 산출물로 확인했다(2026-10-23, 스크래치 폴더로 `vite build --config vite.main.config.ts`): 엔진의 `require("node:sqlite")` 는 `agent/main.js` 의 `defaultLoader()` 안에 지연 호출로 남는다. **다만 같은 에이전트 번들의 청크(`index-*.js`) 맨 위에 번들된 undici 의 `require("node:sqlite")` 가 하나 더 있고**, 이것은 이 변경 전 빌드(2026-10-22)에도 있었다 — 에이전트 프로세스는 원래부터 시작할 때 `node:sqlite` 를 불러 왔다(Electron 43 에는 있다). Plan 168 범위 밖이라 그대로 두었다.
- **진단 창 행**: IPC `code.contextStoreStatus`(`methods.ts` `CodeContextStoreStatus` → `IpcRouter` 는 `WorkspaceIdPayload` 로 검증해 전달 → `preload.ts` `code.contextStoreStatus` → `desktopApi.ts` `ContextStoreStatusView`). 에이전트의 `contextStoreStatus` 는 꺼져 있으면 열지 않고 `enabled:false` 만, 켜져 있으면 요약(상대 위치 · 스키마 · 세대 · 메시지 · 브랜치 · 지연 · SQLite 판 · Node 등급 · OneDrive · 보관 파일 수 · 마지막 오류 코드)만 돌려준다 — 절대 경로 · 원문 오류 없음. `DiagnosticsModal` 의 `contextStoreLabel` 은 **꺼짐 · 확인하지 못함 · 쓸 수 없음(사유 · 세부 코드) · 사용 중** 을 서로 다른 문구로 가르고(신뢰하지 않은 폴더나 모양이 틀린 답은 "꺼짐" 이 아니라 "확인하지 못함"), 작업공간이 없으면 묻지 않는다. 문구는 `strings.ts` 의 `diagnostics.field.contextStore` 와 `diagnostics.contextStore.*` ko/en 쌍.
- **상태 키**: `FORWARDED_STATUS_KEYS` 에 `context-store` 를 더했고, 렌더러 `RECORDED_STATUS_KEYS`(`RunTimeline.tsx` · `TaskThread.tsx` — 두 파일의 값이 같아야 하는 기존 규칙)에도 넣었다. 저장소가 꺼졌다 · 다시 시작했다 · 원본을 남기지 못했다는 줄이 런이 끝난 뒤에도 남는다.
- **슬래시 분류**: `readOnlySlashCommands.ts` 의 `SUPPORT` 에 `context-store` — `allows` 가 인자 없음 · `status` · `doctor`(·`--integrity`)만 받는다. `backup` · `doctor --quarantine` 은 쓰기라 거절하고 지원 형태(`/context-store [status|doctor [--integrity]]`)를 말하며, 모델에게 넘기지 않는다.

## Plan 169 — 도구 카드와 도구 출력 게이트 (2026-10-24)

- `desktop/src/renderer/tabs/code/chat/toolOutputGate.ts`(새, 순수): `gateViewOf(output)` — 카드가 받은 `output` 문자열이 `gate` 를 가진 JSON 이면(실패 갈래의 `{error, result:{…, gate}}` 포함) 문자열 결과를 감싼 `{ output, gate }` 의 `output` 을 본문으로, `gate.original` 이 `stored:true` 이고 ID 모양이 맞으면 `stored:{artifactId, bytes}`. 그 밖은 원문 그대로. `formatStoredBytes(bytes)`.
- `ToolCard` — 끝난 카드의 본문(`detailSource`)을 `gateViewOf` 에 통과시키고, 보관된 원본이 있으면 펼치지 않아도 보이는 한 줄 `p.tool-card__stored`(`toolCard.storedOriginal` — "전체 출력 {size} 저장됨({id})" / "Full output {size} stored ({id})")과 `button.tool-card__copy`(`toolCard.copyArtifactId` — "ID 복사" / "Copy ID", 클립보드 실패는 삼킴)를 그린다. 아티팩트를 편집기 탭에서 읽기 전용으로 여는 버튼은 Plan 170(복원 API) 뒤. 게이트가 꺼져 있으면 envelope 가 없어 지금과 같다.
- 시험: `desktop/test/component/qa169-tool-card-gate.test.tsx`(3).

## Plan 170 — 보관된 도구 출력 보기 · `/context-store search` (2026-10-24)

- IPC `code.restoreContextArtifact`(`IpcMethods.CodeRestoreContextArtifact`): 요청 zod `RestoreContextArtifactPayload`(`workspaceId` · `art_…` 형식의 `artifactId` · 선택 `cursor`, `strict`), 응답 zod `RestoreContextArtifactResult`(에이전트가 돌려주기 전에 `parse`). main 은 `forward` 만 — 저장소는 에이전트 프로세스(`DesktopAgentRuntime.restoreContextArtifact`)에서만 연다. 한 번 64 KiB(`VIEWER_RESTORE_BYTES`), 실패는 코드(`ARTIFACT_NOT_FOUND` · `ARTIFACT_HASH_MISMATCH` · `STORE_GENERATION_CHANGED` · `CURSOR_INVALID` · `RESTRICTED` · `CONTEXT_STORE_UNAVAILABLE`). preload `api.code.restoreContextArtifact` 와 `CODED_METHODS`.
- 도구 카드(`ToolCard`): 보관된 원본이 있고 작업공간이 열려 있으면 [저장된 출력 보기] — 커서로 최대 16쪽(1 MiB)을 받아 `connect-file-previewed`(`relPath: art_….txt`, `virtual: true`, `reveal: true`)로 오른쪽 보기 창(`ViewerPanel`)의 읽기 전용 탭에 띄운다. 보기 창은 `virtual` 항목의 [기본 앱으로 열기] 를 끄고 `reveal` 이면 접힌 창을 편다. 실패는 `ipcErrorCode` → `storedErrorKey` 로 코드별 문구(`toolCard.viewStoredError.*`).
- `/context-store` 분류(`readOnlySlashCommands`): `search` 는 읽기라 실행, `index` 는 쓰기라 `backup` · `doctor --quarantine` 처럼 거절하고 모델에게 넘기지 않는다.
- 시험: `test/component/qa170-tool-card-stored-view.test.tsx`, `test/unit/qa168-context-store-slash.test.ts`, `test/contract/ipc-wiring-contract.test.ts`.

## Plan 171 — 세션 훅 · 재개 · 저널 규칙 (2026-10-24)

- **세션 훅:** 에이전트(`DesktopAgentRuntime.noteConversationRun`)가 화면(Code · Home)마다 열린 대화를 기억한다. 다른 대화의 첫 실행이 오면 이전 대화의 `sessionEnd`(저장소 · 저널이 켜져 있으면 session-end 체크포인트)와 새 대화의 `sessionStart` 를 내고 그 실행에 `resume: true` 를 단다. `shutdown` 은 열린 대화의 `sessionEnd` 를 2초 상한 안에서 낸다. 이 발화는 저장소 설정과 무관한 기본 켜짐 변경이다(Plan 166 D-14 예외 표).
- **클라이언트 식별자:** `desktop:<에이전트 프로세스 무작위>`(`DESKTOP_CONTEXT_STORE_HOST`) — 재개 스냅샷 1회 판정의 단위.
- **재개 표시:** 엔진의 상태 사건 `previous state loaded (…)`(갱신 키 `context-store`, 이미 전달되는 키)가 실행 화면에 한 줄로 — 한국어 "이전 상태를 불러왔습니다 (규칙 N, 작업 N, 미해결 문제 N)".
- **되돌리기 기록:** `summariseChanges` 가 커밋 결과를 `journalUndoCheckpoint` 로 저널에.
- **IPC `code.contextStoreRule`(신규, `IpcMethods.CodeContextStoreRule`):** 요청 zod `ContextStoreRulePayload`(`workspaceId` · `sessionId` · `evt_…` · `pin`/`unpin` · `actionId`, `strict`). main 은 `forward` 만, 에이전트가 신뢰 · 저널 · 대상(그 대화 · 지금 브랜치의 `rule_set`)을 확인한다. 실패는 코드(`JOURNAL_UNAVAILABLE` · `RULE_NOT_FOUND` · `INVALID_INPUT`), `CODED_METHODS` 에 등록. `code.contextStoreStatus` 는 선택 `sessionId` 를 받아 `journal: {enabled, lostEvents, degraded, rules?}`(규칙 글 200자, restricted 는 글 없이)를 함께 돌려준다.
- **진단 창:** "세션 저널" 줄(켜짐/꺼짐 · 기록하지 못한 이벤트 수)과 지금 화면 대화(`useOptionalAgentConversation().currentSessionId`)의 규칙 목록, 규칙마다 [고정]/[고정 해제] — 렌더러가 실제로 `code.contextStoreRule` 을 부르고 목록을 다시 읽는다(ipc-reachability 통과). 클래스 `diagnostics-modal__journal*`(스타일 `components.css`), 문구 `diagnostics.journal.*`(ko/en).
- **`/context-store` 분류:** `state` · `rule list` 는 실행, `checkpoint` · `rule pin|unpin` 은 쓰기라 거절(지원 형태 `/context-store [status|doctor [--integrity]|search <query>|state|rule list]`) — 모델에게 넘기지 않는다.
- 시험: `test/unit/qa171-desktop-journal.test.ts`, `test/component/qa171-diagnostics-journal.test.tsx`, `test/unit/qa168-context-store-slash.test.ts`, 계약 둘.

## Plan 173 — `/context-store stats` · `mcp` (2026-10-24)

- **슬래시 분류**: `readOnlySlashCommands.ts` 의 `context-store` 가 `stats`(지표 읽기) · `mcp`(외부 클라이언트 연결 명령 안내)를 실행 형태로 받는다. `purge` 는 dry-run 형태까지 거절한다. 지원 형태(`/context-store [status|doctor [--integrity]|search <query>|state|rule list|stats|mcp]`)를 말하고 모델에게 넘기지 않는다. purge 는 CLI · VS Code 에서 실행한다.
- 데스크톱 설치 페이로드는 `resources/mcp` 전체를 `extraResource` 로 싣는다. 그래서 `context-store` 사이드카(`resources\mcp\node\context-store\server.cjs`)도 따라 들어간다. 다만 `ConnectCode.exe` 는 Node 로 실행할 수 없다(`RunAsNode` 꺼짐). 외부 클라이언트가 자기 Node 로 띄운다.
- 시험: `test/unit/qa168-context-store-slash.test.ts`.

## 편집기 crash stash 수명과 복구 선택

`EditorArea`의 `stashReadyFor`는 현재 작업공간의 초기 읽기가 끝난 뒤에만 dirty mirror를 허용한다. 읽기 실패는 빈 stash로 해석하지 않는다. `recovery`가 있으면 초기 빈 탭이나 일부 복원 탭으로 기존 파일을 덮지 않는다. `restoreFromStash(paths)`는 고른 파일을 dirty 탭으로 되돌리고 나머지 후보를 유지한다. 마지막 복원 뒤에는 기존 파일을 즉시 지우지 않고 500ms mirror가 dirty 탭으로 교체한다. `discardStash`도 mirror를 통해 처리하여 먼저 복원한 dirty 탭은 남긴다.

복구 UI는 `.app-shell`(없는 시험 환경에서는 body)에 portal로 표시해 열린 파일이 없거나 Home이 활성인 때에도 보인다. FocusTrap·aria-modal·화면 높이 상한을 쓰며 버리기는 기본 포커스가 아니다. 보류 후보도 workspace 전환의 unsaved count에 포함한다. `departedWorkspaceRef`는 AppContext의 기존 확인을 거친 전환 뒤 옛 mirror의 교체를 허용한다. cold boot에서 다른 workspace의 stash를 발견하면 해당 작업공간 열기/명시적 버리기를 제시한다. 다른 작업공간에 복원하는 버튼은 없고, 열기 실패는 안내하며 원본을 유지한다. 단일 창·단일 stash 파일이라는 기존 저장 형식은 유지한다.

회귀 시험: `editor-crash-stash-lifecycle.test.tsx`, `editor-external-change-state.test.tsx`, `code-pane-group.test.tsx`, `editor-hard-restart.spec.ts`. 본문·경로 로그는 추가하지 않는다.

### GUI 파일·복구본의 원자 교체

`agentShared.atomicWrite`와 `EditorStashService.write`는 임시 파일을 쓴 뒤 코어 `renameWithRetry`로 교체한다. EPERM/EACCES/EBUSY는 기존 코어 정책대로 최대 5회 추가 재시도하며, 읽기 전용·영구 오류는 원본을 유지하고 임시 파일을 지운다. stash 실패 경고에는 코드만 남긴다. `agent-atomic-write-retry.test.ts`는 7개 시험으로 공유 잠금·영구 오류·바이트 보존·stash 보존·로그 경로 비노출을 확인한다.

## 설정 저장 순서와 실패 복원

`main/DesktopSettingsRepository.ts`의 `inFileOrder(file, operation)`는 파일별 Promise 큐로
같은 repository의 읽기·변경을 호출 순서대로 실행한다. `readCurrent(file)`는 큐 안에서만
캐시를 읽거나 최초 디스크 읽기를 한다. `update`·`remove`·`importSanitized`·`resetToDefaults`·
`migrate`는 읽기부터 병합·교체·캐시 갱신까지 같은 작업으로 처리하고, 공개 `backup`도
그 순서를 따른다. 초기화·마이그레이션 내부는 `backupCurrent`로 큐를 재진입하지 않는다.
실패한 Promise는 호출자에게 거절되지만 다음 작업을 막지 않으며, 끝난 큐 항목은 제거한다.
`fileFor(scope, workspaceRoot)`는 사용자/작업공간 파일을 고르며 루트 없는 작업공간 쓰기는
기존 `WorkspaceScopeUnavailableError`로 거절한다. 서로 다른 사용자/작업공간 파일은
독립적으로 진행한다. 별도 프로세스·repository 간
외부 편집을 병합하는 파일 잠금은 이 큐의 계약에 포함되지 않는다.

`writeTo`는 요청마다 PID·UUID가 다른 임시 파일을 만들고 `AtomicFile.renameWithRetry`로
교체한다. writeFile 자체의 부분 실패도 finally에서 해당 임시 파일만 정리하고, 성공한
교체 뒤에만 캐시를 게시한다. 기존 파일을 먼저 지우지 않는다. 성공 로그에는 절대 경로와
설정 값을 넣지 않는다.

`state/settingsWriteTracker.ts`의 `beginSettingsWrite(dispatch, key)`는 최신 요청 여부를
판별하는 함수를 돌려준다. WeakMap으로 AppContext별 상태를 분리하고 일반 설정과
`useLayoutPreset` 단축 표면이 같은 키의 순서를 공유한다. 늦은 실패는 최신 UI를 덮지
않고, 최신 실패는 저장소를 다시 읽어 그 키만 복원한다. 조회도 실패하면 기존 값으로
되돌리는 경로를 유지한다. `RegistrySettingsPanel`은 저장/초기화 실패 뒤 값과 출처를
다시 읽고, 조회 세대 번호로 오래된 성공·실패 응답을 무시한다.

회귀 목록: `settings-concurrency.test.ts`는 사용자/작업공간·cold/warm 각 10묶음,
동일 키 순서·삭제·가져오기·초기화 백업·마이그레이션·부분 쓰기 실패·큐 회복·조회 순서·
독립 파일 진행·실제 외부 읽기 부하를 확인한다. `settings-save-race.test.tsx`는 일반
설정/단축 버튼 간 늦은 실패, 연속 실패의 실제 저장 값 복원, 다른 키 보존, 레지스트리의
역순 응답을 확인한다. `settings-save-concurrency.spec.ts`는 실제 GUI에서 동시 변경
20묶음을 3회 실행하고 화면·공개 조회·JSON·재시작 결과를 대조한다. Windows에서는
소유 테스트 파일을 읽기 전용으로 바꿔 실제 저장 실패·UI 복원·권한 복구 후 재시도·
재시작까지 검증한다.

## 설정 JSON 적용 결과와 화면 반영

`SettingsRawJsonEditor.apply`는 적용 직전 저장된 overrides를 다시 읽어 baseline과 다르면 쓰기·reset 없이 미리보기를 닫고 재로딩을 안내한다. 적용 수·거부 수는 미리보기나 요청 키 수가 아니라 실제 main 응답을 쓴다. 거부된 키·번역된 사유는 적용 후에도 최대 8개 표시한다. 값은 로그에 싣지 않는다. 정상 저장 후 `settings.get`→`readUiSettings`→`SET_SETTINGS`로 shell 테마 등의 표시를 갱신한다. 화면 갱신 실패는 저장 실패와 다른 한/영 안내를 사용한다. 다시 편집·미리보기·불러오기 때 이전 결과를 지운다. 쓰기 후 reset 순서는 유지한다. 이 검사는 renderer의 최종 확인이며 다른 프로세스와의 원자적 설정 CAS를 새로 제공하는 것은 아니다.


### QA1029 T4 (2026-10-29) — 다시 연 대화의 카드 · 표시 리더

- **`CodeAgentService.restoredTranscript(messages)`:** `visibleTranscript` 를 메시지마다 지나며 도구 카드 항목(`role: "tool"`, `toolName` · `ok` · `input` · `content`)을 제자리에 끼운다. 실패 판정은 엔진 기록 모양 `{error, result?}` 으로 한다. 결과가 없으면 `ok` 를 두지 않아 화면이 "취소됨" 으로 닫는다.
- **`restoredTranscriptWithCards(messages, events, cards)`:** 결과 카드(`role: "result"`, `runId` · 파일 목록)를 **구조로** 끼운다. 체크포인트의 실행 뒤 대화(`afterSessionBlob` 의 messages)가 지금 대화의 앞부분이면 그 끝 자리(`runEndIndex`)에 둔다. 비교는 `countsAsConversation` 메시지의 지문(역할 · 글 · 도구 호출 id/이름/입력 · 도구 결과)으로 한다. 앞부분이 아니거나(되감기 · 압축) 두 기록이 같은 자리를 가리키면 두지 않는다. 글 대조는 없다.
- **`restorableFromCheckpoints` · `restorableCheckpoints`:** 후보는 같은 세션의 적용된(committed · redone) 기록 중 파일을 바꿨고 스냅숏이 있는 것이다. undo/redo 창 안에서 만든 실행은 빼며, 이는 방어선이다. 스냅숏은 하나씩 읽어 끝 자리만 남긴다(`snapshotEndIndex`). 상한은 최신 50개 · 블롭 32 MiB · 합계 128 MiB 이고, 결과는 (대화 · 저장 판 · 메시지 수 · 마지막 지문 · 후보) 열쇠로 캐시한다(16항목). **압축 뒤에는 그 앞 실행들의 복원 카드가 보이지 않는다** — 되돌리기는 오른쪽 패널 "되돌릴 수 있는 실행" 목록으로 한다.
- **같은 목록 · 좌표:** `resumeSession` 과 `loadSessionHistory` 가 이 목록을 함께 쓴다. `restorableCheckpoints` 는 신뢰 · `undo.enabled` 문을 지난 같은 세션의 체크포인트만 준다.
- **`classifyCheckpointFiles`:** `listUndoCheckpoints` 와 함께 쓰는 분류기다.
- **`RunTimeline`:** `restoredToolItem` · `restoredResultItem` 이 백필 항목을 라이브와 같은 `ToolCard` · `RunResultCard` 로 그린다.
- **`ToolCard`:** `toolResultFacts.exitCodeUnknownNote` 로 "⚠ 종료 코드 모름" 과 이유 한 줄을 보인다(DESKTOP-BUG-007).
- **`RunResultCard`:** `toolsFailed` 면 read-only 결과에 "완료" 와 녹색 체크를 쓰지 않는다(DESKTOP-BUG-011). `RunTimeline` 이 끝난 도구 전부 실패(거부 제외)로 판정한다.

## 저장된 작업 대화 복원 · 작업별 알림 · 양쪽 패널 폭 (자율 QA 2026-11-05, F-01 ~ F-03, 독립 검토 반영)

소스는 본 트리에 없다(`desktop/` 삭제 상태). 패치 `Debug/qa-20261105-autonomous/fix/desktop-f01-f03.patch` 를 적용한 소스 기준 설명이다.

- **`agent/coworkTaskHistory.ts` (새 파일):** 작업 대화의 읽기 전용 조회.
  - `coworkSessionPath(workspaceRoot, taskId)`: `.connect-code/desktop-sessions/cowork/<sanitize 된 id>.json`. 실행(`coworkSessionStoreFor`)과 같은 이름을 쓴다.
  - `readCoworkTaskHistory(filePath, workspaceRoot) -> { status: "ok"|"missing"|"corrupted"|"unreadable", messages, truncated, permanent? }`: `lstat` · `realpath` · 파일 핸들의 `stat` · `readFile` · `JSON.parse` 만 한다. `FileSessionStore` 를 쓰지 않는다(`loadOrCreate` 는 파일을 만들고 손상본을 옮긴다). lease 를 잡지 않는다. 마지막 조각의 링크 · 폴더 · 16 MiB 초과 · 부모 폴더 정션으로 작업공간 밖인 경로는 `unreadable` + `permanent`(다시 읽어도 같다), 대화 모양이 아니면 `corrupted`. 핸들은 파싱 전에 닫는다 — Windows 는 읽는 핸들이 열려 있으면 저장의 rename 을 거절한다. 같은 파일을 읽는 호출은 수정 시각 · 크기가 같을 때만 진행 중인 읽기 하나를 함께 받고, 서로 다른 파일은 차례로 읽는다. 변환은 엔진 `displayMessages`(마지막 20말), 글 합계 100만 자 상한. 압축 앵커가 있으면 `truncated`.
  - `wasCompacted(session)`(내부): 압축을 거친 대화인가 — 앵커 턴, capsule · 옛 요약 system 메시지, `summaries` · `compactedFrom` 이 비어 있지 않음. 참이면 `truncated` 다. capsule 압축 결과에는 앵커 턴이 없을 수 있다. 모양이 다른 필드는 압축으로 치지 않는다.
  - `countCoworkTurnsSince(messages, before) -> number`: `before`(실행 시작 때의 메시지들) 뒤로 생긴 사람의 턴 수. 객체가 아니라 user 턴 내용의 **개수**로 잰다 — 압축이 메시지를 복제하므로 객체로 재면 남은 옛 턴이 새 턴이 되어 복원에서 맞는 턴을 뺐다. 대기열 묶음은 지시마다 하나, 엔진이 지은 턴과 앵커는 0. 옛 턴이 같은 실행의 압축으로 사라진 뒤 같은 지시가 새로 오면 옛 턴으로 세어진다(그 턴이 한 번 더 보이는 쪽). `DesktopAgentRuntime.executeRuntimeAdmitted` 가 Cowork 실행의 끝 사건에 `persistedTurns` 로 싣는다(저장에 실패한 예외 갈래는 0).
  - `coworkInstructionFromTurn(text)`: 저장된 user 턴에서 사람이 친 지시만 꺼낸다. Cowork 는 시스템 안내 · 프로젝트 지침 · 기억을 user 턴 앞에 붙이고 문서 작업은 지시를 작업 설명 사이에 한 번 더 끼우므로, 그대로 그리면 말풍선에 시스템 프롬프트가 뜬다. 머리글 상수(`COWORK_REQUEST_HEADING` 등)는 프롬프트를 짓는 `CoworkRunService` 도 함께 쓴다. 문서 작업 봉투를 먼저 찾는다(지시 안의 머리글이 끝줄을 끌고 오지 않게). 머리글 없는 턴은 실행 중 조종 메시지이므로 그대로 돌려주되, `buildCoworkSystemPrompt` 첫 줄로 시작하면 빈 글을 돌려 말풍선을 만들지 않는다.
- **`CoworkContentService.getCoworkTaskHistory(payload)`:** 프로젝트 해석 → `sanitizeCoworkId` → `orchestrator.tasks.get`(이 프로젝트 작업인지) → 읽기. IPC `cowork.getTaskHistory`(`S.TaskPayload`), `UNTRUSTED_READ_ONLY_METHODS` 에 있다.
- **`PaneSplitter`:** 누른 자리에서 `DRAG_THRESHOLD_PX`(3) 미만으로 움직이면 끌기가 아니다(`pressedAtRef`). 넘은 뒤에는 끝날 때까지 손을 따르고, 드래그마다 문턱을 새로 잰다. 키보드 · 더블클릭은 그대로다. Cowork 탭의 손잡이 둘만 이 컴포넌트를 쓴다.
- **`CoworkContext`:** 활성 작업이 바뀌는 효과 하나에서 그 작업만 읽는다(`restoreTaskHistory`). 채운 작업은 다시 읽지 않고 일시적 `unreadable` 만 다음 선택 때 다시 읽는다. `historyToken` 은 마지막 요청만 유효하게 해 A→B→A · 프로젝트 전환의 늦은 응답을 버린다. 실행 중에는 읽지 않는다 — `runsInFlight` 는 `run.started` 부터 끝 사건까지이며, "실행 중" 표시와 달리 `cowork.job.*` 로 먼저 꺼지지 않는다. `finishedRuns` 는 채우기 전에 끝난 실행이 파일에 남긴 턴 수(끝 사건의 `persistedTurns`, `countedRuns` 로 실행마다 한 번)이고 파일 끝의 그만큼을 빼 중복을 막는다. 전송은 진행 중인 읽기를 최대 3초 기다리고, 그 사이 프로젝트가 바뀌었으면 `COWORK_PROJECT_NOT_FOUND` 로 실패시켜 옛 대상에서 시작하지 않는다.
- **`normalizeTaskHistory` · `mergeRestoredEvents`:** 저장본을 `restored: true` 사건으로 바꾸어 앞에 놓는다. 승인 · 질문 카드는 만들지 않는다. 상한을 넘으면 복원의 오래된 쪽이 양보한다. 잘림 · 손상 · 읽기 실패는 `COWORK_HISTORY_NOTICE_TYPE` 표식 하나로 스레드 안내가 된다(파일 없음은 종전의 빈 안내).
- **`TaskThread`:** 복원된 답은 말풍선 하나로 끝낸다(다음 글 조각과 잇지 않는다). 결과 없이 끝난 복원 도구는 "취소됨". `ThreadAnnouncer` 는 `key={task.taskId}` 로 작업마다 새로 만들고, 처음 카운터는 지금까지 끝난 실시간 항목 수이며 복원 항목은 세지도 읽지도 않는다. 같은 작업에서 목록이 줄면(프로젝트 다시 열기, 사건 상한) 카운터를 내린다. 영구 실패 안내는 `cowork.thread.historyUnavailable`.
- **`tabs/cowork/coworkPaneLayout.ts` (새 파일):** `coworkPanesFit(layoutWidth, sidebarSize)` 는 두 패널을 함께 둘 수 있는지(작업 목록 저장 폭 + 서랍 바닥 280 + 가운데 360 + 손잡이 둘), `coworkPaneWidths(input) -> { sidebar, artifact }` 는 실제로 그릴 폭이다. 저장 폭을 넘지 않고 가운데 몫을 남기되 패널 최솟값(작업 목록 200, 서랍 280) 밑으로는 내려가지 않는다. 폭을 아직 모르면(`null`) 저장 폭 그대로.
- **레이아웃:** 양쪽 패널은 어느 폭에서도 흐름 안에 있다(`layout.css` 에서 Cowork 의 `position: absolute` · 판 패딩 · 미디어 쿼리를 없앴다). `CoworkTab` 이 `.cowork-tab__layout` 을 `ResizeObserver` 로 재서 위 두 함수로 폭을 정하고 인라인으로 쓴다. 폭 0(탭 숨김)은 무시한다. 들어가지 않으면 먼저 연 쪽을 닫아 `parkedPane` 에 기억하고, 들어가게 되면 되돌린다. 사용자가 직접 닫은 패널은 `parkedPane` 에 들어가지 않으며, 저장소에 쓰지 않는다. 좁을 때의 산출물 자동 열기는 넓어질 때로 미룬다. 스플리터의 `size` 도 그린 폭을 받아 키보드 조작에 무반응 구간이 없다. `--cowork-drawer-w` 는 입력창의 알약 여유 계산에만 쓴다.
- **로그 계약:** `coworkTaskHistory` 는 계측 없음. 부수효과 없는 읽기이고 실패는 `status` 로 돌아간다.
