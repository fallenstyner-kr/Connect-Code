# 43. 전 계층 검증 보고서 — 2026-08-12

커밋 `1fe3a6dd`(gui_replace/27 남은 21건) 직후 실행한 전 계층 검증 기록이다.
**E2E를 포함한다** — `npm run desktop:test`는 E2E를 포함하지 않으므로(AGENTS.md §8.3.4)
따로 돌렸고, 이 문서는 그 회차의 기록이다.

| 항목 | 값 |
| --- | --- |
| 커밋 | `1fe3a6dd` (브랜치 `fix/plan-121-review-findings`) |
| E2E 회차 | `desktop/e2e-runs/2026-08-12T01-16-49-572Z/` |
| E2E 모드 | **dev** (`out/main/main.js`). packaged 모드 아님 — §5 참조 |

## 1. 결과

| 계층 | 파일 | 통과 | 실패 | skip | 시간 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 루트 (core/CLI/engine) | — | 1,933 | 0 | 2 | 116s |
| desktop 단위 | 85 | 1,258 | 0 | 3 | — |
| desktop 컴포넌트 | 26 | 287 | 0 | 0 | — |
| desktop 계약 | 4 | 25 | 0 | 0 | — |
| desktop 보안 | 1 | 5 | 0 | 0 | — |
| **desktop E2E** | **15** | **83** | **0** | **0** | **331s** |
| **합계** | — | **3,591** | **0** | **5** | — |

정적 게이트:

```text
typecheck (root)       0 errors
typecheck (desktop)    0 errors    ← desktop/test까지 검사한다
quality:static         reachable 479/336 · 신규 오펀 없음 · 낡은 인용 없음
```

## 2. E2E — 기능별 단일 · 연동

`e2e-report.mjs`의 분류: **green — no failure to classify.**

| spec | 건 | 무엇을 확인하나 | 성격 |
| --- | ---: | --- | --- |
| `a11y.spec.ts` | 7 | axe 위반 0(환영·Code·Cowork), Tab만으로 모든 컨트롤 도달, 포커스 가시성, 200% 확대에서 가로 넘침 없음, forced-colors 생존 | 단일 |
| `sec.spec.ts` | 6 | sandbox+contextIsolation, Node 전역 부재, 브리지가 raw `ipcRenderer`를 노출하지 않음, 프로덕션 CSP, 외부 origin 이동 거부, 알 수 없는 IPC 채널 거부 | 단일 |
| `code.spec.ts` | 6 | Code 셸 부팅, 부팅 중 미처리 렌더러 오류 없음 | 단일 |
| `code-pane-tabs.spec.ts` | 7 | 탭 열기/닫기/전환, 미저장 표시 | 단일 |
| `code-chat-roundtrip.spec.ts` | 9 | 프롬프트 → 실행 → 타임라인 왕복 | **연동** |
| `chat-composer-reachable.spec.ts` | 5 | 실행 중에도 composer 도달·전송 | **연동** |
| `editor-language-services.spec.ts` | 4 | Monaco 언어 서비스 기동, 렌더러 오류 없음 | 단일 |
| `permission-mode.spec.ts` | 4 | 권한 모드별 승인 흐름 | **연동** |
| `execution-log.spec.ts` | 9 | 실행 로그가 실제 실행에서 기록·조회됨 | **연동** |
| `mcp-agent-call.spec.ts` | 1 | 번들 MCP 서버 호출 결과가 타임라인까지 도달 | **연동** |
| `cowork-artifact-tabs.spec.ts` | 7 | 산출물 탭 열기·전환·미저장 가드 | 단일 |
| `cowork-document.spec.ts` | 5 | 문서 편집·저장·리비전 | **연동** |
| `cowork-image.spec.ts` | 4 | 이미지 산출물 생성·캔버스 왕복, 렌더러가 지어낸 asset 핸들 거부, 미지원 내보내기 형식 거부 | **연동** |
| `crash-recovery.spec.ts` | 7 | 복구 재적재 후 렌더러 생존, **미저장 버퍼 생존**, 설정 파일 파싱 유지, 최근 작업공간 유지, 에이전트 재시작 후 stash 유지 | **연동** |
| `perf-baseline.spec.ts` | 2 | 기동·파일 열기·메모리 표본, 이후 회차와 비교할 baseline 기록 | 계측 |

**green이 얼마나 의미 있는가.** [explan/42](42-e2e-failure-classification.md)는 이 스위트가
"매번 다른 1건으로 붉어진다"고 기록한다. 이번 회차는 83/83이고 flaky 0이다. 그것은 **한 번의
관측**이지 간헐성이 사라졌다는 증거가 아니다 — 42가 요구하는 확정에는 반복 회차가 필요하다.
다만 이번 회차에 한해 분류할 실패가 없었다는 사실은 기록으로 남는다.

## 3. 이번 커밋이 새로 덮은 것

커밋 `1fe3a6dd`가 더한 테스트를 계층별로 요약한다. 숫자보다 **무엇을 고정했는지**가 중요하다.

| 영역 | 파일 | 고정한 성질 |
| --- | --- | --- |
| 문서 스타일 | `test/cowork-document-style.test.ts` (20) | 주입 payload 4종이 내보낸 HTML에 실행 가능한 형태로 나오지 않는다. `documentStyleCss`는 **호출자가 아니라 자기가 받는 것**을 검증한다 |
| 이미지 validator | `test/cowork-image-validator.test.ts` (11) | 도형 규칙·중복 id·`objectOrder` 일관성. **역검증이 만들게 한 파일** — 이 검증기에 테스트가 하나도 없었다 |
| 상태 마이그레이션 | `test/state-migration-backup.test.ts` (15, 1 skip) | 백업하지 못하면 변환하지 않는다. 미리보기가 실제 변환과 **같은 것**을 말한다 |
| Provider 라우팅 | `test/provider-image-routing.test.ts` (14) | provider와 라우터가 **같은 파생 함수**를 쓴다. 활성 프로필이 목록 첫 번째가 아닐 때도 우선된다 |
| 캔버스 | `canvas-filters`(26) · `canvas-view`(20) · `layer-model`(14) · `shape-tools`(9) · `canvas-mapper`(65) | 미리보기와 내보내기가 같은 수식, 패널은 위가 먼저, 화살표는 kind가 아니라 polyline |
| 설정 | `raw-settings-document`(15) · `settings-raw-json`(10) | 저장된 override만 편집, 삭제는 초기화, 낡은 버퍼는 적용 거부 |
| 복구 | `user-data-recovery`(15) | 손상된 설정 파일을 덮어쓰기 전에 격리. 안전 모드 카운터 이관 |
| autopilot | `autopilot-dashboard`(16) · `workflow-event-wiring`(6) | 진행률은 완료/전체, `runId`로 소유 관계, 복원본을 지우지 않는 병합 |

## 4. 역검증 (mutation)

이 회차의 신규·변경 코드에 대해 **129건**의 돌연변이를 넣고 해당 테스트가 실패하는지 확인했다.

```text
확인      129건 (돌연변이 → 정확히 대응하는 테스트가 실패)
미확인      0건
```

되돌려 보낸 13건의 처리:

- **6건은 코드를 지웠다** — 어떤 입력으로도 실패시킬 수 없는 가드였다. 두 벌짜리 검증기
  (pdf pageSize ↔ `documentPageCss`), JavaScript가 이미 하는 일(`asObject`의 모양 가드),
  캐시가 이미 보장하는 중복 방지 플래그(격리 `Set`, `migrationBackedUp`), 도달 불가능한
  타입 가드(`workflow.runId`), `clampZoom`이 이미 답하는 0 크기 가드.
- **7건은 테스트가 약했다** — `toMatchObject`가 추가 키를 허용해 **문서 전체를 보내도
  통과**한 건이 대표적이다. 그 밖에 악성 문자열을 `"evil"`로만 찾던 단언, 활성 프로필이
  목록 첫 번째라 갈라지지 않던 사례, 캐시 때문에 밟히지 않던 경로.

역검증이 **테스트 파일 하나를 새로 만들게 했다**는 점을 따로 적는다. polyline 점 검사를
없애는 돌연변이가 저장소의 모든 스위트를 통과했고, 원인은 `validateImageCanvas`에 테스트가
전무했다는 것이었다.

## 5. 이 회차가 덮지 **않은** 것

보고서에서 가장 중요한 절이다.

- **packaged 모드 E2E.** dev 번들(`out/main/main.js`)로 돌았다. `CONNECT_CODE_E2E_PACKAGED=1`
  경로 — fuses, ASAR integrity, 서명, Squirrel 설치 — 는 이 회차에 포함되지 않았다.
  `npm run gui:exe` 후 별도 실행이 필요하다.
- **심볼릭 링크 3건**(desktop 단위) — 이 머신은 Developer Mode가 꺼져 있어 링크를 만들 수
  없다. 판정 규칙(`linkEscapesWorkspace`)은 분리해 검증하므로 규칙 자체는 덮여 있다.
- **권한 거부 시 백업 실패**(루트 1건) — Windows에서 `chmod`가 디렉터리 쓰기를 막지 못한다.
  POSIX에서는 실행된다.
- **Plan 43 §4.2 심볼릭 링크 거부**(루트 1건) — 위와 같은 이유.
- **드래그 상호작용** — Fabric 포인터 제스처는 jsdom에서 실행할 수 없다. 자르기가 백분율
  입력이고 도형이 고정 위치에 놓이는 이유이며, 그 결정은 코드 주석에 근거와 함께 있다.
- **마스크 · Session 버전 체계 · 자유 그리기 · `User data/cache/`** — 구현하지 않았으므로
  덮을 것도 없다. 각각의 근거는 GUI_Plan 07/08/09/11과 gui_replace/27에 있다.

## 6. 재현

```bash
npm run typecheck && npm run desktop:typecheck
npm run quality:static
npm test
npm run desktop:build          # E2E 전제 — 없으면 전 spec이 skip되고 exit 0이 된다
npm run desktop:test
npm run desktop:e2e            # 회차 기록은 desktop/e2e-runs/<runId>/
```

또는 한 번에: `npm run verify:all` (`desktop:test:full`이 빌드 → desktop:test → E2E를 묶는다).
