# 32. Code 중앙 단일 창과 탭 그룹 (GUI_Plan 41)

Code 탭 중앙 영역을 편집기 위·채팅 아래의 고정 2분할에서 **탭 하나짜리 단일 창**으로
바꾼 변경의 설계 근거와 함수 계약을 기록한다. renderer 전용이며 main/agent/IPC 계약,
설정 키, Cowork 버전 라인은 건드리지 않았다.

## 1. 왜 분할을 없앴는가, 그리고 그 대가를 어떻게 갚았는가

사용자 결정은 "편집기와 채팅을 동시에 보이게 하지 않는다"였다. 각각 자기 내용을
보여주고 사용자가 탭으로 고른다.

그 결정이 만드는 유일한 실질적 손실은 **승인 카드를 놓치는 것**이다. 승인 대기는
사용자가 답할 때까지 런이 **멈춰 있는** 상태이고, 채팅 탭에 있지 않으면 "에이전트가
그냥 멈췄다"로 보인다. 그래서 이 변경은 분할 제거만으로 끝나지 않는다.

| 갚은 방법 | 구현 |
| --- | --- |
| 채팅 탭 알람 | `code-pane-tab--alarm` — 1.2초 주기(≈0.83Hz) 펄스 |
| 하단 승인 바 | `ApprovalBar.tsx` — 탭을 옮기지 않고 허용/거부 |
| 채팅 고정 첫 탭 | 리듀서 불변식. 어떤 경로로도 닫히지 않는다 |

**둘 중 하나라도 빠지면 이 변경은 미완이다.** 분할이 없으므로 알람과 바가 "런이
멈춰 있다"를 알리는 **유일한** 신호다.

## 2. 세 가지 불변식

```text
1. 탭 스트립에 있는 항목은 전부 마운트되어 있고, 활성 항목 하나만 보인다.
2. 탭을 닫을 때만 언마운트한다.
3. 채팅은 언제나 index 0이며 닫을 수 없다.
```

1·2는 성능 선택이 아니다. 언마운트가 곧 데이터 손실인 지점이 셋 있다.

| 지점 | 언마운트 시 |
| --- | --- |
| `TerminalPanel.tsx` cleanup | `terminalKill` — **PTY 세션이 종료된다** |
| `AgentChat` `outbox`/`visibleRunIds` | 전송 대기 메시지와 표시 중인 런 목록이 사라진다 |
| `EditorArea` 버퍼 | 열린 버퍼·더티 편집이 사라진다 |

즉 비활성 탭을 언마운트하면 **탭 전환만으로 실행 중인 작업이 죽는다.** `App.tsx`가
최상위 탭을 `hidden`으로만 감추는 이유와 같고, 같은 규칙을 한 단계 아래에 적용했다.

3은 사용자 결정이자, 분할 없이 갈 수 있게 해 주는 조건이다. 채팅은 항상 같은 자리에
있고, 사라질 수 없고, 클릭 한 번 거리다.

## 3. `paneGroup.ts` — 순수 리듀서

DOM 의존이 없다. 저장소의 `permissionMode.ts`·`codeBlocks.ts`와 같은 패턴이다.

```ts
type PaneItemId = "chat" | "terminal" | `file:${string}`;
interface PaneGroupState { readonly order: readonly PaneItemId[]; readonly activeId: PaneItemId }

paneGroupReducer(state, action): PaneGroupState
```

| 액션 | 계약 |
| --- | --- |
| `open` | 중복을 만들지 않는다. 이미 있으면 활성화만. `activate: false`로 배경 열기 |
| `close` | **`"chat"`이면 상태를 그대로 반환한다.** 활성 탭이면 오른쪽 이웃, 없으면 왼쪽 |
| `activate` | 목록에 없는 id는 무시 |
| `move` | `id === "chat"`이면 무시. `toIndex`는 `[1, len-1]`로 클램프 |
| `rename` | `file:old` → `file:new`. 탐색기가 파일을 옮겼을 때(S-6) |
| `reset` | 워크스페이스 전환(S-4). 복원 상태를 함께 넘길 수 있다 |

### `order[0] === "chat"`을 리듀서가 지키는 이유

렌더 시점에 `order.filter(...)`로 채팅을 앞에 끼워 넣는 방식이면 저장·복원·재정렬마다
같은 보정을 반복해야 하고, **한 곳을 빠뜨리면 채팅이 두 번 나타나거나 사라진다.**
`normalizeOrder()`가 새 `order`를 만드는 모든 경로를 통과하므로 보정 지점이 하나다.

닫기 버튼을 UI에서 그리지 않는 것만으로는 부족하다 — 단축키·복원·프로그램 경로가
UI를 우회할 수 있으므로 리듀서도 스스로 거부한다.

### 복원 규칙 (`restorePaneGroup`)

`localStorage`의 `connect.code.panes.<workspaceId>`. 저장은 있는 그대로 하되 **로드 시점에
`file:*`를 버린다** — 파일 내용은 IPC로 읽어야 하고 그 사이 삭제·이동됐을 수 있다.
`terminalEnabled === false`면 `"terminal"`도 버린다(열 수 없는 탭이 남는다).
JSON 손상·모르는 id는 조용히 기본값으로 — 레이아웃 선호가 앱을 막아서는 안 된다.

## 4. `CodePaneGroup.tsx` — 두 목록의 동기화

편집기 버퍼는 `EditorArea`에 그대로 두었다. 스태시(`stashBuffers`)·디스크 감시
(`watchFiles`)·이동 추적 effect가 전부 `tabs` 배열에 의존하고 있어, 그것까지 올리면
레이아웃 변경이 편집기 데이터 소유권의 재작성이 된다.

**그룹은 탭 목록을, 편집기는 탭 내용을 소유한다.** 대신 목록이 둘 생기므로 동기화
불변식을 테스트로 고정했다.

```text
order에 있는 file:P  ⇔  editor.tabs에 relPath === P 인 버퍼가 있다
```

전파 경로:

| 사건 | 편집기 → 그룹 |
| --- | --- |
| `connect-file-opened` | `onOpenFile(relPath)` → `open` |
| `connect-entry-deleted` | `onCloseFile(relPath)` → `close` |
| `connect-entry-moved` | `onRenameFile(from, to)` → `rename` |
| 워크스페이스 전환 | 콜백 없음 — 양쪽이 같은 `workspaceId` 변경에 반응 |
| 라벨·더티·⟳ | `onTabsChanged(tabs)` |

`onCloseFile`/`onRenameFile`은 **`setTabs` 업데이터 바깥에서** 호출한다. React가
업데이터를 두 번 호출할 수 있고, 스트립에 알리는 것은 재생할 성질의 일이 아니다.
그래서 `tabsRef`가 필요하다.

### `EditorAreaHandle`

| 메서드 | 계약 |
| --- | --- |
| `getTab(relPath)` | **클릭 시점에** 최신 상태를 읽는다. 대화상자가 열린 사이 자동저장이 버퍼를 저장했을 수 있다(S-11) |
| `saveTab(relPath)` | 성공 시 resolve, **실패 시 reject** — "저장하고 닫기"가 실패를 알아야 한다 |
| `discardTab(relPath)` | 저장 없이 버퍼 폐기 |
| `relayout()` | `display:none` 뒤에서 0×0으로 남은 Monaco를 재측정(S-15) |

## 5. 저장·닫기 순서

```text
저장 요청 → 성공 → 탭 닫기 + 버퍼 제거
         → 실패 → 탭을 그대로 두고 오류 표시 (닫지 않는다)
```

**저장 실패인데 탭이 닫히면 확인 대화상자가 오히려 편집을 잃게 만든다.** 저장은 CAS
검사를 통과해야 하고, 파일이 그 사이 디스크에서 바뀌었으면 정상적으로 실패한다 —
드문 일이 아니라 흔한 경로다.

`UnsavedTabDialog`가 `ConfirmDialog`를 확장하지 않는 이유: 그 컴포넌트의 계약은
`onResolve(confirmed: boolean)`이다. 세 번째 결과를 넣으면 반환 타입이 바뀌고 **현재
모든 호출자가 함께 바뀐다** — 이 변경과 무관한 파일을 건드리게 된다. `FocusTrap`과
`.confirm-dialog*` CSS는 재사용한다.

기본 포커스는 **저장하고 닫기**, `Escape`는 **취소**. 반사적으로 누르는 답은 아무것도
잃지 않는 쪽이어야 한다.

## 6. `APPROVAL_RESOLVED`가 왜 이벤트가 아니라 클라이언트 액션인가

바를 만들기 전에 먼저 고쳐야 했던 기존 결함이다. `pendingApprovals`에서 항목이
지워지는 경로는 둘뿐이었다 — `run.approval.expired`와 런 종료. **사용자가 답한 것을
지우는 경로가 없었다.**

지금까지 드러나지 않은 이유는 `ApprovalCard`가 응답 여부를 컴포넌트 로컬 상태로 들고
스스로 숨기기 때문이다. 그런데 하단 바와 탭 알람은 이 공유 목록으로 그린다 — 그대로
두면 **이미 허용한 승인이 계속 남고 탭이 계속 점멸한다.**

새 IPC 이벤트(`run.approval.resolved`)를 만들지 않은 이유: 그건 main/agent 변경이고,
**결정이 렌더러에서 시작되므로 렌더러가 이미 답을 알고 있다.** 질문도 같은 구멍이
있어 `QUESTION_RESOLVED`를 대칭으로 추가했다.

### 리로드 부활 문제 (`approvalResolution.ts`)

해결이 클라이언트 액션이라 **이벤트 스트림에 흔적이 없다.** 렌더러가 리로드되면
리플레이가 `run.approval.requested`를 다시 전달하고, 이미 답한 승인이 바에 되살아난다.
런이 아직 실행 중이면 사라지지도 않는다.

`sessionStorage`에 워크스페이스 스코프로 해결된 id를 보관하고, 리듀서가
`run.approval.requested`를 받을 때 조회한다. `sessionStorage`를 고른 이유는 **리로드를
건너 살아남으면서 창과 함께 죽는** 유일한 저장소이기 때문이다 — 런의 수명과 정확히
같다. `localStorage`는 며칠씩 stale id를 들고 있고, in-memory는 이 문제를 못 막는다.

목록은 200개로 상한을 둔다. 언제 잊어도 되는지 알려 주는 신호가 없기 때문이다.

## 7. 렌더 루프를 만들지 않는 의존성

`applyEvent`는 이벤트 **하나마다** `pendingApprovals`를 새 객체로 복사한다. 그래서
`AgentChat`의 상향 전달 effect와 `EditorArea`의 `onTabsChanged` effect는 **객체가 아니라
id를 이어 붙인 문자열**을 의존성으로 쓴다. 객체를 그대로 넣으면 스트리밍 델타가
흐르는 동안 매 프레임 effect가 재실행된다. `EditorArea`의 watch effect가 이미 같은
이유로 `tabs.map(...).join("|")`을 쓰고 있다.

## 8. 함께 고친 두 가지

- **`TerminalPanel` 0폭 리사이즈** — `ResizeObserver`가 `display:none`에서
  `contentRect.width === 0`을 받아 `cols`를 하한 20으로 클램프하고 PTY를 20열로
  줄인다. 숨겨진 동안 셸이 리플로우되어 출력이 깨진다. 지금은 터미널이 열리면 항상
  보이는 상태라 재현되지 않고, **탭으로 바뀌는 순간 생기는** 결함이므로 같은 변경
  안에서 고쳤다.
- **`.editor-area__tabs` CSS** — 스트립이 옮겨가며 이 변경이 만든 죽은 규칙이라 함께
  지웠다.

## 9. 범위 밖으로 남긴 것

- **앱 종료 경로** — 이 계획의 범위 밖으로 남겼다가 **후속 작업에서 닫았다**(§11).
  탭 닫기와 앱 종료는 다른 경로이고 후자는 main 변경이라 분리했다.
- **`Ctrl+S`의 전역 동작** — `EditorArea`의 window 리스너라 채팅 탭 활성 중에도
  동작한다. 통합 후에도 기존 동작을 유지하기로 했다.
- 좌우 분할 그룹, 탭을 다른 패널/OS 창으로 분리, 파일 탭 세션 복원.
- `connect.code.chat.height` 키는 읽지도 쓰지도 않게 됐지만 삭제 마이그레이션을 만들지
  않았다. 남은 키 하나는 무해하고, 마이그레이션 코드가 더 비싸다.

## 10. 검증

| 명령 | 결과 |
| --- | --- |
| `npm run typecheck` | 통과 |
| `npm run desktop:typecheck` | 통과 |
| desktop unit | 57 files / 594 통과 |
| desktop component | 9 files / 98 통과 |
| desktop contract | 3 files / 20 통과 |
| desktop security | 1 file / 5 통과 |

**반증 확인**: `EventReducer`의 `APPROVAL_RESOLVED`를 무력화하면
`approval-bar.test.tsx`의 "drops the answered request"와 "does not resurrect an
approval"만 실패한다. 통과하는 테스트는 그 규칙을 검증하지 않는 테스트다.


---

## 11. 후속: 종료 시 미저장 편집 확인 (2026-08-06)

§9에서 "범위 밖"으로 기록했던 결함을 별도 작업으로 닫았다. 탭 닫기(renderer)와 앱
종료(main)는 다른 경로이므로 분리한 것이고, 방치할 항목이 아니었다.

### 결함의 실제 경로

```text
유휴 상태(runs=0, jobs=0)에서 종료
→ shouldConfirmClose가 false — 확인 없음
→ will-quit이 "의도된 종료는 크래시가 아니다"라며 stash 삭제
→ 다음 부팅에 복구 제안 없음
→ 저장하지 않은 편집이 흔적 없이 사라진다
```

**의도된 종료가 아니었다. 아무도 묻지 않았기 때문이다.** 그리고 앱은 알 수 있었다 —
crash stash가 바로 그 더티 버퍼를 이미 들고 있다.

### 왜 렌더러에 묻지 않는가

`countUnsavedBuffers()`는 stash 파일을 읽는다. 종료 경로는 렌더러 응답에 의존하기
가장 나쁜 시점이다 — 바쁘거나, 죽었거나, 이미 teardown 중일 수 있다. 확인 대화상자를
renderer modal이 아니라 native dialog로 만든 이유(`closeGuard.ts` 상단 주석)와 정확히
같은 근거다.

### 왜 필수 필드인가

`CloseActivity.unsavedFiles`를 선택 필드로 두면 빠뜨린 호출자가 `undefined > 0` →
`false`로 **조용히 옛 동작을 얻는다.** 이 필드가 존재하는 이유가 바로 그 조용한
누락이므로 컴파일 실패로 만들었다.

### 왜 stash를 그대로 두지 않는가

대안 B는 "확인 후 종료해도 stash를 남겨 다음 부팅에 복구를 제안한다"였다. 채택하지
않았다. stash의 계약은 **"존재하면 지난 실행이 비정상 종료했다"**이고(`EditorStashService`
상단 주석), 사용자가 경고를 읽고 종료를 고른 뒤에도 복구 화면이 뜨면 그 신호가
무의미해진다. 사용자에게 "복원할 수 없습니다"라고 말했으면 그대로 하는 것이 정직하다.

### 수용한 한계

| 한계 | 근거 |
| --- | --- |
| 종료 직전 0.5초 내 편집은 세지 못함 | 렌더러가 stash를 500ms 디바운스로 쓴다. 이를 닫으려면 종료 경로에서 렌더러에 동기 질의해야 하는데, 위에서 거부한 바로 그 의존이다 |
| 읽을 수 없는 stash는 0으로 셈 | 그런 stash는 다음 부팅에도 복구 불가이므로, 확인을 띄워도 구제되는 편집이 없다 |

현재 100% 손실이 최대 0.5초 창으로 줄었다.

### 검증

`desktop/test/unit/close-guard.test.ts` 10건(신규 3건: 미저장 단독 확인, 문구 구분,
런+미저장 동시 표기). **반증 확인** — `unsavedFiles > 0` 절을 제거하면 정확히
"prompts for unsaved editor buffers with no agent work at all" 1건만 실패한다.
desktop unit 597 / component 98 / contract 20 / security 5 전부 통과.


---

## 12. 드래그 재정렬 검증 (2026-08-06)

§10의 첫 검증에서 드래그는 "리듀서 클램프로 보호되지만 좌표 계산은 미검증"으로
남겨 두었다. 그 공백을 두 층으로 닫았다.

### 12.1 jsdom이 답할 수 없는 것

| 층 | 검증하는 것 |
| --- | --- |
| 컴포넌트 (`code-pane-group.test.tsx`) | drop index 산술 — before/after 판정과 removal shift |
| e2e (`code-pane-tabs.spec.ts`) | Chromium이 실제로 drag 이벤트를 이 요소들에 전달하는가 |

jsdom은 `DataTransfer`도 `getBoundingClientRect`도 구현하지 않는다. 그래서 컴포넌트
테스트는 둘 다 만들어 넣는데, 그러면 **`draggable` 속성·`dragover`의
`preventDefault`·실제 요소 기하가 전부 검증 범위 밖**이 된다. e2e가 그 질문을 묻는
유일한 곳이다.

### 12.2 테스트를 두 번 고쳐야 했다

**첫 번째** — `fireEvent.dragOver(el, { clientX })`가 `clientX`를 **조용히 버린다.**
핸들러에는 `undefined`로 도착해 `clientX < midpoint`가 항상 false가 되고, 모든 드롭이
"after"로 읽힌다. 초안은 그 상태로 통과했다 — **"before" 분기를 한 번도 실행하지 않고.**
`new MouseEvent(type, { clientX })`를 직접 만들고 `dataTransfer`를 `defineProperty`로
붙이는 방식으로 교체했다.

**두 번째** — removal shift(`if (from < toIndex) toIndex -= 1`)를 제거해도 아무
테스트도 실패하지 않았다. 원인은 초안이 **마지막 탭**을 대상으로 드롭했기 때문이다.
리듀서가 `toIndex`를 `order.length - 1`로 클램프하므로 목록 끝에서는 shift가 있으나
없으나 결과가 같아 버그가 가려진다. **파일 4개 + 중간 탭 대상**이 둘을 구분하는 최소
사례다.

두 경우 모두 "통과하는 테스트가 그 규칙을 검증하지 않는" 상태였고, 반증을 돌리지
않았다면 그대로 남았을 것이다.

### 12.3 반증 결과

| 되돌린 규칙 | 실패한 테스트 |
| --- | --- |
| `before` 판정 무력화 (항상 after) | "drops a later tab in front of an earlier one" 1건 |
| removal shift 제거 | "accounting for the removal shift" 1건 |
| `draggable={false}` (renderer 재빌드 후 e2e) | "reorders tabs by dragging" 1건 |

세 번째가 e2e의 핵심 주장을 증명한다 — 통과가 Chromium의 실제 drag 파이프라인을
거친 결과이지 우연이 아니라는 것.

### 12.4 결과

- 컴포넌트 4건 추가 (16건), e2e 신규 6건.
- e2e는 드래그 외에 **분할 부재**, **채팅 닫기 버튼 부재**, **탭 전환 시 채팅 pane
  마운트 유지**, **마지막 편집기 탭 종료 시 채팅 복귀**도 실제 앱에서 확인한다.
