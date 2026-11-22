# 격리 실행본 GUI QA

`Report/qa1105-autonomous/`는 현재 작업 트리에 desktop 소스/테스트 설정이 없는 상태에서도 선택된 패키지 실행본을 검증하는 별도 시험 묶음이다. 제품 동작을 수정하지 않으며 기존 `desktop:test`·E2E·릴리스 게이트를 대신하지 않는다.

## 실행과 경계

```powershell
node node_modules/typescript/bin/tsc -p Report/qa1105-autonomous --noEmit
node node_modules/@playwright/test/cli.js test --config Report/qa1105-autonomous/qa.config.cjs
```

실행 대상은 `support.ts`의 `EXE` 상수다. 테스트는 HOME/USERPROFILE/APPDATA/LOCALAPPDATA·프로필·작업공간·패키지 캐시를 격리하고 localhost의 결정적 SSE 서버만 사용한다. 실모델 API 키를 읽지 않으며 모델은 셸 명령을 발행하지 않는다. 터미널 시험은 격리된 작업공간에서 `echo QA_TERM_n`만 실행한다. 종료는 해당 실행이 소유한 PID 트리만 처리한다. 임시 데이터는 재현을 위해 보존한다.

## 주요 함수

- `launch(id, options) -> App`: 임시 설정/프로필을 준비하고 패키지 EXE를 CDP 포트와 함께 시작한다. `App.close()`는 창 종료 후 유예하고, 필요한 경우 소유 PID 트리를 종료한다. 생성시각을 포함한 `metrics`로 종료 뒤 자식 잔존을 확인한다.
- `Stub.script(marker, steps)`: 합성 사용자 마커별로 텍스트·지연 스트림·잘린 스트림·HTTP 실패·무응답·제한된 파일 도구 호출을 지정한다. 요청 원문 대신 카운터와 마커를 증거로 쓴다.
- `journal(id, test, result, finding, next)`: `[TEST]`·`[RESULT]`·`[FINDING]`·`[NEXT]` 형식으로 작업 로그를 추가하며 텍스트는 `clean`을 통과한다. 이 함수의 쓰기 실패는 QA 실패이며 제품 로깅/제어 흐름에는 영향이 없다.
- `native-window.ps1`, `native-dialog.ps1`: 정확한 앱 PID, 이미지 이름, 테스트 프로필 식별자를 먼저 확인한 뒤 해당 창에만 크기 변경·대화상자 응답을 보낸다. 식별자 불일치는 제품 실패와 구분한다.

## 시험 목록

| 파일 | 검증 범위 |
| --- | --- |
| `01-explore.spec.ts` | Home/Code/Cowork·편집기·설정 존재, 시작·종료 |
| `02-adversarial.spec.ts` | 빈/공백/제로폭/긴 한글 입력, 더블클릭, 빈/잘못된/잘린/인증 실패/무응답 처리와 복구, 취소 경합, 탭/설정/실제 창 크기 변경, 반복 편집/외부 충돌, 설정 검증과 재실행 |
| `03-state.spec.ts` | 승인·거부·취소 뒤 실제 파일 일치, Cowork 작업 이력의 화면 복원과 모델 컨텍스트 비교, 동일 파일명 A↔B 작업공간 분리 |
| `04-surfaces.spec.ts` | 터미널·검색 결과 매핑·뷰어·진단, Cowork 직접 편집/저장/복원·버튼 가림·예약 입력 검증·비활성 커넥터 안내 |
| `05-undo.spec.ts` | 파일을 먼저 읽고 편집한 뒤 결과 카드에서 undo/redo를 반복하며 CRLF·한글 바이트 비교 |
| `06-cowork-race.spec.ts` | 늦은 작업 응답의 소속, 실제 대화 요소와 접근성 알림을 분리한 상태 오염 검사 |
| `07-plan.spec.ts` | 잘못된 계획 인자와 도구 없는 완료 주장에 대한 실패 안내·일시 중지·재시도 상한. 정상 계획 완주를 증명하지 않는다. |
| `08-plan-normal.spec.ts` | 모델 요청의 단계 문맥에 맞춰 계획·실행 응답을 나누는 `PlanStub.respond`. 두 단계 파일 내용·종료 상태를 대조한다. |

`QA_RUN`은 증거 회차 이름을 지정한다. 중단/전환 반복은 `QA_ROUNDS`로 늘릴 수 있으며 `QA_CLEAR_SESSIONS=1`이면 12회마다 새 대화를 만든다. 메모리 증가를 누수로 단정하지 않고 준비 후 프로세스·핸들·스레드·메모리 표본을 함께 해석한다.

`summarize.cjs`는 지정된 최종 분류 회차의 Playwright JSON을 읽어 `scenario-summary.json`을 만든다. 전체를 한 번에 통과한 수치로 바꾸지 않으며, 회차·시나리오 이름·상태·시간과 증거 파일을 함께 보존한다.

## 증거 해석

결과는 `Debug/qa-20261105-autonomous/`의 회차별 JSON, DOM 덤프, 스크린샷, WORKLOG와 최종 QA 보고서에 남긴다. 실패한 locator/사전조건은 제품 결함으로 세지 않는다. `innerText`에도 CSS로 잘라 숨긴 접근성 텍스트가 포함될 수 있으므로, 대화 오배정은 `.task-thread__assistant-msg`와 `.visually-hidden`을 구분한다. 클릭 가능성은 단순 DOM 존재 대신 `elementFromPoint`와 실제 Playwright 클릭으로 확인한다.

패키지 SHA와 관찰 범위를 고정하고 최신 소스에 대한 판정과 분리한다. 파일 해시 일치만으로 서명 신뢰를 주장하지 않는다. REA 그래프가 부분 분석이면 원인 설명에도 그 한계를 기록한다.

## 수정 검증 사본 `Report/qa1106-desktop/` (2026-11-06)

`qa1105-autonomous` 의 사본이다. `support.ts` 의 `EXE` 는 `QA_EXE` 환경변수 또는 `desktop/forge-out-qa1106-r3-20261106/`, 증거는 `Debug/qa-20261105-autonomous/fix/`, 임시 폴더 이름은 `qa1106-desktop`(네이티브 도우미의 식별 문자열도 같이 바꿈). 15개 시나리오는 그대로 회귀로 돌린다.

| 파일 | 검증 범위 |
| --- | --- |
| `09-fix-f01.spec.ts` | 완료 · 멀티턴 · 취소 · 실패 작업의 재실행 복원, 시스템 프롬프트 누출 없음, 파일 무변경, 빠른 전환, 후속 지시의 화면 · 모델 일치, F-02 알림, 손상 · 없음 · 읽기 실패 · 긴 대화, 손상 뒤 다음 지시 |
| `14-fix-i.spec.ts` | 묶음 I. `contextTokens` 16000 에서 T1 · T2 저장 → 재시작 → 고르지 않은 작업에 T3 → 압축 뒤 선택: `persistedTurns` 1, T2 말풍선 · 답 유지, 잘림 안내. 창 1500 에서 저장 폭 480 / 720 의 1 · 2px 끌기 무변경과 실제 끌기 저장. Code 탭 EDIT 에서 실제 git 분기로 병합 거절(카드 "거부됨", 추적 경고 없음, 파일 그대로)과 승인(병합, 경고 유지). |
| `10-fix-f03.spec.ts` | CSS 폭 800 · 1022 · 1023 · 1024 · 1200 · 1426 · 1438 · 1439 · 1440, 서랍 열림 · 닫힘에서 저장 · 탭 · 본문 · 서랍 · 손잡이 중심점, 1024 실제 클릭 · 재실행 유지 |

폭은 `Emulation.setDeviceMetricsOverride` 로 정한다. 이 환경의 배율 1.25 에서는 1023 · 1439 가 소수 폭(예: 1439.2)이 되어 `max-width` 분기를 타지 않는 것으로 측정됐다(서랍이 흐름 안에 있어 겹침도 없다). 그래서 1022 · 1438 을 함께 재서 분기 안쪽을 본다.
