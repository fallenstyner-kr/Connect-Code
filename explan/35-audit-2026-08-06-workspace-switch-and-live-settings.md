# 35. 전수 재감사 — 작업공간 전환 데이터 손실과 라이브 설정 배선 (2026-08-06)

GUI_Plan(42문서)·gui_replace(22문서)를 다시 훑고, **문서의 ✅를 증거로 인정하지 않는**
방식으로 재확인했다. 그 결과 "완료"로 적힌 영역에서 결함 3건을 더 찾았다.

## 0. 왜 감사 방법을 바꿨나

직전 감사는 상태 표를 근거로 "Plan 41만 미구현"이라 판정했다. 그 뒤 실제로 코드를
고치고 앱을 설치해 보면서 **✅ 영역에서만 결함 3건**이 나왔다(종료 시 미저장 편집,
`GitHub, Inc.` 게시자 표기, 제거 시 바로가기 잔존).

공통점은 하나다. **정적 게이트가 전부 초록이었다.** 그래서 이번에는 문서가 아니라
코드와 실행을 증거로 삼았고, 지난 3건이 속했던 유형을 우선 조사했다.

- 되돌릴 수 없는 사용자 데이터 경로
- 배포 산출물의 사용자 가시 메타데이터
- **구조는 있으나 배선이 끊긴 것**

## 1. [높음] 작업공간 전환이 미저장 편집과 복구본을 함께 파괴했다

GUI_Plan 06이 `⚠️ dirty 확인 미구현`으로 남겨 둔 항목인데, 실제 피해는 표기보다 크다.

```text
폴더 열기 → SET_WORKSPACE
→ EditorArea가 workspaceId 변화에 무조건 setTabs([])   (확인 없음)
→ stash effect가 새 workspaceId + 빈 목록으로 write
→ write([])가 clear() 호출
→ 미저장 편집도, 크래시 스태시도 사라진다
```

핵심은 마지막 두 줄이다. 스태시는 `editor-stash.json` **파일 하나**이고 워크스페이스별로
나뉘어 있지 않다. 그래서 전환 직후의 빈 write가 이전 워크스페이스의 복구본까지 지운다.
방금 고친 종료 경로 결함과 같은 계열이지만 **대화상자가 아예 없고 복구 수단까지
없앤다**는 점에서 더 나쁘다.

### 진입점이 둘이었고 동작이 달랐다

| 경로 | 동작 |
| --- | --- |
| 제목표시줄·환영화면·명령 팔레트 → `AppContext.openFolder` | 최근 목록 갱신 포함 |
| **파일 트리의 `chooseWorkspace`** | `SET_WORKSPACE`를 **직접 dispatch** — 우회 |

가드를 한쪽에만 두면 가드가 아니다. `FileTree.chooseWorkspace`가 `openFolder`에
위임하도록 바꿔 **분기 자체를 없앴다**(중복 제거가 아니라 구멍 제거다).

### 구현

- `desktop/src/renderer/state/unsavedBuffers.ts` — 더티 버퍼 개수 레지스트리.
  컨텍스트가 아닌 모듈 값인 이유: 읽는 쪽이 렌더가 아니라 **이벤트 핸들러**다. 사용자가
  폴더를 고른 순간의 값이 필요하고, 컨텍스트로 만들면 아무도 표시하지 않는 숫자 때문에
  키 입력마다 소비자가 재렌더된다.
- `EditorArea` — `onTabsChanged` effect에서 개수를 발행하고, 언마운트 시 0으로 지운다.
  지우지 않으면 존재하지 않는 편집을 경고하게 되고, **행동할 수 없는 경고는 확인
  대화상자가 읽히지 않게 되는 가장 빠른 길**이다.
- `AppProvider.openFolder` — 폴더를 고른 **뒤** 확인한다. 피커를 열었다 취소한 사용자는
  아무것도 바꾸지 않았으므로 심문하지 않는다.

### 검증

`desktop/test/component/workspace-switch-guard.test.tsx` 7건. **반증** — 가드를
무력화하면 정확히 3건이 실패한다.

## 2. [중간] 스케줄러 설정이 저장만 되고 반영되지 않았다

`coworkSchedulerEnabled`는 `main.ts`가 **부팅 시 한 번** 읽는다. `applyLiveSetting()`에
등록돼 있지 않아, 설정 화면에서 끄면 값은 저장되고 UI는 새 값을 보여주는데 **실행 중인
스케줄러는 계속 돈다.** 재시작 안내도 없다.

`SchedulerService.setEnabled()`는 정확히 이 용도로 존재하는데 **호출자가 하나도
없었다.** 구조는 있고 배선만 끊긴, AGENTS.md §8.3.3이 경고하는 바로 그 유형이다.

수정: `applyLiveSetting`에 `coworkSchedulerEnabled` 분기 추가.

### 재발 방지

`settings-registry-wiring.test.ts`에 **`main.ts`에서 `desktopSettings.<key>`로 읽는 키를
소스에서 추출해, 전부 `applyLiveSetting`에 등장하는지** 검사하는 테스트를 넣었다.
새로 캐시되는 설정이 조용히 재시작 전용이 되는 대신 여기서 실패한다.

소스를 문자열로 검사하는 이유: 결함이 **없는 분기**이고, 있는 분기만 실행하는 테스트는
없는 분기를 볼 수 없다.

## 3. [낮음] 테마 기본값 안내가 레지스트리와 어긋났다

설정 화면이 "기본값 어두움"이라고 안내했지만 레지스트리와 `uiSettings.ts`는 둘 다
`light`다. `uiSettings.ts`의 주석이 "they drifted apart before"라고 적어 둔 그 드리프트가
**값은 고쳐졌는데 안내 문구에만 남아 있었다.**

## 4. 확인했으나 결함이 아니었던 것

| 대상 | 결과 |
| --- | --- |
| `coworkSchedulerEnabled` / `coworkMaxAssetPixels` 소비처 | 레지스트리 밖 참조가 각각 1·2건뿐이라 의심했으나 실제 소비처 존재 |
| SET-008 factory reset | `DesktopSettingsRepository.resetToDefaults` + `SettingsTransfer.tsx` 구현됨 |
| 설정 백업 회전 | `backup(reason)` 구현됨 |
| 오래된 ❌ 표기(CODE-006/007/010, TEST-006 등) | 전부 2026-08-01 이전 문서의 기록이며 이후 교정됨 |

## 5. [기존·미해결] E2E 게이트가 매 실행 실패한다

### 관측

전체 e2e 실행에서 **모든 테스트가 통과해도 종료 코드가 1**이다.

```text
61 passed (5.5m)
1 error was not a part of any test
PLAYWRIGHT_EXIT=1
```

앞서 나는 이것을 "초록으로 보이는 스위트가 크래시를 낸다"고 적었다. **틀렸다.**
스위트는 초록이 아니라 **실패한다.** 리스트 리포터의 "61 passed"만 보면 초록으로
보이지만 게이트로서는 항상 빨강이다. 이 정정이 심각도를 바꾼다 — 무시되는 크래시가
아니라 **통과할 수 없는 게이트**다.

### 실제 원인 (관측한 것)

```text
Worker teardown timeout of 60000ms exceeded.
Failed worker ran 27 tests, last 10 tests were: …
```

크래시가 아니라 **행업**이다. `code=3221226505`(`STATUS_STACK_BUFFER_OVERRUN`)는
Playwright가 60초 후 워커를 강제 종료한 *결과*다.

그리고 그 이유가 프로세스 누수다. 한 세션의 e2e 실행 후 측정:

```text
electron.exe 살아 있는 프로세스: 290
경로: <repo>/node_modules/electron/dist/electron.exe
```

앱이 종료되지 않아 Playwright의 핸들이 풀리지 않고, 그 비용이 워커 teardown에서
청구된다. `launch.ts`의 주석이 **이 실패를 이미 예견해 적어 두었다** — 완화가
불충분했던 것이다.

### 이번 작업이 원인이 아님 (배제 실험 2회)

| 실험 | 결과 |
| --- | --- |
| 이번에 추가한 스펙 전부 제외하고 실행 | 동일하게 발생 (54 통과 + 오류 1건) |
| 이번에 추가한 종료 확인 절(`unsavedFiles`) 비활성화 후 재빌드 | 동일하게 발생 (exit 1) |

개별 스펙 단독 실행에서는 재현되지 않는다(3/3 통과, exit 0).

### 시도한 것과 결과

| 시도 | 결과 |
| --- | --- |
| `delay()` 타이머 `unref` | 유지 — 옳은 위생이나 단독 효과 없음 |
| 종료 후 프로세스 트리 무조건 kill | **누수 감소 측정됨**(누적 290 → 1회 실행 40~45). teardown 타임아웃은 그대로 |
| tree kill을 `close()` 대기 **앞**으로 이동 | **되돌림** — 개선 없고 테스트 1건이 실패로 뒤집혔다 |

**해결하지 못했다.** 세 번째 시도가 실패한 시점에서 추측을 덧붙이는 것을 멈췄다.
효과가 측정된 두 변경만 남기고 나머지는 되돌렸다. 남은 문제는 `app.close()`가 왜
정착하지 않는지에 대한 별도 조사가 필요하다 — 앱의 `will-quit` 예산, APP-012 네이티브
모달, 그리고 utility process 수명이 후보다.

### 영향

- `npm run desktop:e2e`는 현재 **항상 exit 1**이다. 릴리스 런북이 이 게이트를 쓰면 통과할 수 없다.
- 워커가 강제 종료되는 시점에 진행 중이던 테스트가 있으면 **그 테스트가 무작위로 실패**한다
  (관측: `cowork-image.spec.ts`, `a11y.spec.ts`가 각각 한 번씩).
- e2e 실행마다 Electron 프로세스가 남아 머신 자원을 잠식한다(정리함).

## 6. 검증

| 게이트 | 결과 |
| --- | --- |
| `npm run typecheck` / `desktop:typecheck` | 통과 |
| desktop unit | **607** |
| desktop component | **109** |
| contract / security | 20 / 5 |
| e2e (소스) | 61건 전부 통과. **단 스위트 종료 코드는 1** — §5의 기존 teardown 결함 |
