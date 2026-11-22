# Cowork Changelog

Cowork는 `connect-code` 앱(현재 1.6.4)과 **별도 버전 라인**으로 관리한다.

- 버전 소스: `package.json`의 `coworkVersion`
- 생성 상수: `src/cowork/version.ts`의 `COWORK_VERSION` (`node scripts/sync-version.mjs`)
- 규칙: `AGENTS.md` §8.1

버전을 올릴 때 이 파일에 항목을 추가한다. 디스크에 저장된 Cowork 프로젝트는 자신을 만든/수정한 `COWORK_VERSION`을 매니페스트에 기록하므로, 이 changelog가 그 값의 의미를 설명하는 문서다.

## 0.6.2 — 2026-11-07

patch다. 저장 포맷도 API 의 모양도 그대로이고, 사라지던 프로젝트와 다시 열면 비어 보이던
작업 화면을 고쳤다. `AGENTS.md` §8.1 의 0.x 규칙대로 호환성 파괴가 없는 수정이라 `0.Y.Z`
를 올렸다.

- **첫 프로젝트가 목록에서 사라지던 경쟁을 막았다 (`CoworkStore`).** 색인이 아직 없는
  작업공간에서 `init()` 이 "없음" 을 본 뒤 빈 색인을 쓰기 전에, 다른 쪽이 프로젝트를
  등록하면 늦게 온 빈 색인이 그것을 덮었다. 이제 "없음" 을 `mutateIndex` 와 같은
  `index.json.lock` 안에서 다시 확인한 뒤에만 쓴다. 색인이 이미 있으면 잠금을 잡지 않는다
  (IPC 호출마다 도는 경로다). 프로세스 6 개가 동시에 출발하는 40 회차 시험에서 120 개
  중 34 개가 사라지던 것이 0 개가 됐다(`test/cowork-index-lost-update.test.ts`).
- **데스크톱 Cowork 탭:** 작업을 다시 열면 이전 대화가 화면에 돌아온다(읽기 전용 조회
  `cowork.getTaskHistory`). 압축된 대화는 잘렸다고 알린다. 좁은 창에서 서랍이 가운데 칸을
  덮던 배치를 고치고(양쪽 패널이 흐름 안에 있고 폭은 저장·제한된다), 작업을 바꿀 때
  화면 낭독 안내 카운터가 새 응답을 삼키지 않게 했다. 이 부분의 소스는 본 트리에 없고
  패치로만 보관한다(`Debug/qa-20261105-autonomous/fix/desktop-f01-f03.patch`).

## 0.6.1 — 2026-08-26

patch다. 저장 포맷도 API도 그대로이고, **같은 입력에 같은 답**을 준다. 바뀐 것은 답을
찾는 데 드는 시간뿐이다.

- **일어날 수 없는 cron 이 앱을 얼어붙게 하지 않는다.** `computeNextRun` 은 맞는 시각을
  찾을 때까지 1분씩 최대 525,600번(1년치) 돈다. 그 반복마다
  `Intl.DateTimeFormat` 을 **두 개 새로 만들고** cron 다섯 칸을 **다시 파싱해** `Set`
  다섯 개를 만들고 있었다 — 셋 다 루프 안에서 변하지 않는 값이다.

  실측(2026-08-26): `0 0 30 2 *`(2월 30일)로 **71.5초**. 데스크톱의
  `SchedulerService` 는 **main 프로세스**에서 돌고 이 루프에는 양보 지점이 없으므로 그동안
  창과 모든 IPC 가 멈춘다. 그리고 이 값은 예약 화면의 `직접 입력 (cron · 간격)` 에서
  사용자가 직접 칠 수 있다 — `0 0 31 4 *`(4월 31일) 같은 오타 하나로 도달한다.

  불변식을 루프 밖으로 꺼냈다(`compileCron`). **71.5초 → 1.1초** (63배). 요일도 같은
  formatter 에서 읽으므로 두 번째 formatter 가 없어졌다.

  회귀 방지: `desktop/test/unit/cron-search-cost.test.ts` — 상한 15초로 두어 느린
  기계에서 흔들리지 않으면서 불변식이 루프로 돌아오면 잡는다. 같은 파일이 정상 식의
  답과 DST 규칙이 그대로인 것도 함께 고정한다.

## 0.6.0 — 2026-08-25

**minor인 이유는 0.5.0과 같다 — 저장 포맷에 호환성 경계가 생겼다.** 실행 상태 목록에
`succeeded-empty`가 추가됐고, 이 값이 든 `schedules.json`을 0.5.0이 열면
`SCHEDULE_EXECUTIONS_INVALID`로 **파일 전체**를 거부한다(`sanitize`가 모르는 상태의
항목을 버리고, 그 뒤 개수가 맞지 않으면 던진다). 한 필드가 아니라 그 작업공간의 예약
전부가 읽히지 않는다는 뜻이므로 minor로 올린다.

- **끝났지만 아무것도 만들지 않은 실행을 구분한다** (16회차 평가 R16-1).
  `ScheduleExecutionStatus`에 `succeeded-empty`를 추가했다. `succeeded`와 마찬가지로
  종단 상태이고 일정을 다음 회차로 넘긴다 — 다른 것은 **화면에 뭐라고 적히는가**뿐이다.

  실측(2026-08-25): 예약 실행 세 번이 연속으로 `succeeded`로 기록됐는데 개정본은 하나도
  만들어지지 않았고 문서는 빈 문단 그대로였다. Cowork 에이전트는 `domain-tools-only`라
  작업공간의 CSV를 읽을 수 없는데, 그 사실이 결과 어디에도 남지 않았다. 대화형이라면
  사용자가 빈 결과를 즉시 보지만, 예약은 **사람이 보지 않는 시간에 돌라고** 만든
  기능이라 그 침묵이 몇 주씩 쌓인다.

- **상태 목록을 상수로 뺐다.** `SCHEDULE_EXECUTION_STATUSES`. 종전에는 타입 선언과
  `validateSchedule` 안의 배열 리터럴 두 곳에 같은 목록이 적혀 있어, 한쪽만 고치면
  타입은 통과하고 저장된 파일이 거부되는 조합이 만들어졌다.

## 0.5.0 — 2026-08-18

**0.4.2 이후 10커밋(33파일, +3,851/−670)이 버전 없이 쌓여 있었다.** 이 항목은 그 구간을
한 번에 닫는다. minor인 이유는 저장 포맷에 **호환성 경계**가 생겼기 때문이다 —
마이그레이션 레지스트리에 `v1 → v2` 단계가 추가됐고, 0.5.0이 저장한 프로젝트를
0.4.2가 열면 `SCHEMA_TOO_NEW`로 거부한다. 이것은 결함이 아니라 설계다: 낮은 버전이
모르는 스키마를 추측해서 여는 것보다 물러나는 쪽이 데이터에 안전하다.

- **마이그레이션이 다운그레이드하지 않는다.** 파일 버전이 이 빌드가 아는 목표보다
  높으면 `SCHEMA_TOO_NEW`로 끝낸다 — "더 새 빌드에 맡기라"는 메시지와 함께.
- **마이그레이션에 파일 잠금이 붙었다.** `withFileLock(\`${filePath}.migrate.lock\`)`.
  두 인스턴스가 같은 파일을 동시에 옮기면 한쪽의 쓰기가 사라진다.
- **버전을 올리지 않는 마이그레이션 단계를 거부한다.** 그런 단계는 다음 실행에서 자신을
  반복하므로 무한 반복이 된다. 단계마다 사후 조건을 검사한다.
- **JSON 객체가 아닌 파일은 옮기지 않는다.** 이전에는 통과시켜 뒤에서 깨졌다.
- **썸네일 저장소 신설**(`CoworkThumbnailStore`). 산출물 목록이 원본을 읽지 않는다.
- 문서 파이프라인 결함들: 마크다운 가져오기 무한 루프, 중첩 목록 유실, docx 표 손실,
  pptx/xlsx 무응답, 살균기가 코드 샘플을 망가뜨리던 문제, 같은-문서 앵커를 죽은 링크로
  보던 문제.
- 캔버스 편집·설정·복구 경로 21건(`gui_replace/27`).

**이 항목 이후로는 Cowork 도메인을 바꿀 때마다 이 파일에 적는다.** 열 개가 쌓인 뒤에
되짚어 쓰면 무엇이 왜 바뀌었는지 커밋 제목 이상으로 복원되지 않는다.

## 0.4.2 — 2026-08-06

리뷰가 찾았으나 이번 작업과 무관해 보고만 했던 **기존 결함 2건**을 고쳤다. 동작 변경 범위는 MCP 자식 프로세스 환경과 시작 상태 분류에 한정된다.

- **MCP 자식 프로세스에 `HOME`이 전달되지 않았다.** allowlist가 Windows 변수만 담고 있어, macOS/Linux에서 `npx`가 `~/.npm`을, Python 서버가 `~/.cache`를 찾지 못했다. `src/`는 CLI와 VSIX에도 실려 나가므로 Windows 전용 코드가 아니다. 증상은 침묵이다 — 시작하지 못하는 서버는 느린 서버와 구별되지 않는다. `HOME`/XDG, proxy, CA(TLS 검사 게이트웨이), locale, Windows 추가 필수 변수를 allowlist에 넣었다. **자격증명을 넓히지는 않았다** — 무관한 서비스 키가 모든 MCP 서버에 전달되지 않게 하는 allowlist의 목적은 그대로다.
- **서버 자격증명을 넘길 방법이 아예 없었다.** 환경변수로 인증하는 MCP 서버는 조용히 미인증 상태로 시작해 첫 호출에서 실패한다. `CONNECT_MCP_ENV_GITHUB_TOKEN=…`이 자식에게 `GITHUB_TOKEN`으로 도착한다. **설정 필드로 만들지 않은 이유**: `integrations.mcp.servers`는 workspace 쓰기가 가능하므로, 환경변수 이름을 담는 설정 필드는 clone한 저장소가 사용자의 provider 키를 자기가 정의한 서버로 흘려보내는 통로가 된다. 사용자 머신의 접두사는 저장소가 설정할 수 없다.
- **시작 예산이 소진되면 사용자가 꺼둔 서버까지 `failed`로 보고됐다.** 예산 검사가 `enabled`/유효성 검사보다 먼저 실행됐다. disabled·invalid 서버는 시작 시간을 쓰지 않으므로 분류를 먼저 한다. 예산 검사 자체는 그대로 남아 있다(테스트로 고정).
- `McpLifecycle` 생성자에 시작 예산 주입 인자를 추가했다(기본값 동일). 예산 소진 분기는 2분을 실제로 소비하지 않으면 도달할 수 없어, 코드를 읽어서 검증하는 대신 실행해서 검증하기 위한 테스트 seam이다.

## 0.4.1 — 2026-08-06

앞선 릴리스에서 만든 모듈들을 실제 실행 경로에 **연결**하고, 리뷰가 찾은 결함을 고쳤다. 저장 포맷 변경 없음.

**연결**

- `McpLifecycle`이 `McpProtocolSession`을 쓴다. 버전 협상·페이지네이션·roots·취소가 이제 실제로 동작한다. `McpClient` 클래스는 제거했다(파일은 transport 타입만 보유).
- Cowork run이 `capabilitySnapshot`을 `ToolExecutor`에 주입한다. provider schema에 없던 이름을 모델이 지어내도 실행 시점에 거부된다.
- runtime tool 이벤트가 plan step에 반영된다. 연결은 tool 이름 → capability → 그 capability를 후보로 선언한 step 순으로 이뤄지며, 위치 기반 추측이 아니다.
- `CoworkTaskRepository.updatePlan` — 상태 전이 없이 plan만 CAS로 기록한다.

**리뷰에서 나온 수정**

- **취소가 실제로는 아무것도 취소하지 않았다.** `notifications/cancelled`가 클라이언트가 만든 progress token을 `requestId`로 보내고 있었다. 서버는 그런 요청을 모르므로 무시하고 계속 작업했다. 이제 transport가 취소를 소유하고 **실제 JSON-RPC id**를 보낸다.
- **버려진 요청이 나중에 서버를 죽였다.** abort 후에도 pending 항목과 타이머가 남아, 그 타이머가 만료되면 child를 quarantine해 **동시에 진행 중이던 무관한 호출까지** "타임아웃"으로 실패시켰다. abort 시 항목과 타이머를 먼저 제거한다.
- **워크스페이스 절대 경로가 internet 영역 서버에 노출됐다.** roots는 권한을 주지 않지만 URI 자체가 계정명과 디렉터리 구조를 알려준다. `internet-isolated` 서버에는 roots를 주지 않는다.
- **plan 진행 기록이 경쟁 시 유실됐다.** 이벤트마다 독립 체인이 같은 version을 읽어 뒤진 쪽이 `VERSION_CONFLICT`로 조용히 사라졌고, step이 영구히 `running`에 머물렀다. task별로 직렬화하고 읽기를 한 번으로 줄였다.
- HTTP transport가 협상된 `MCP-Protocol-Version` 헤더를 보낸다(2025-06-18 이상 서버는 없으면 400).
- JSON-RPC batch 배열을 처리한다(이전에는 통째로 버려져 해당 요청들이 타임아웃까지 매달렸다).
- 지원하지 않는 서버 요청에 `-32601`을 반환한다(이전에는 항상 `-32603`이라 서버가 재시도할 수 있었다).
- `node:url`을 host-neutral shim에 선언했다.

## 0.4.0 — 2026-08-06

GUI_Plan 38 §7(프로토콜)·§4.4(실행 영역)와 GUI_Plan 39 P1-01/P1-02/P1-03의 실행 계층. **minor로 올린 이유**: plan v2 단계가 `dependsOn`/`candidateCapabilityIds`를 채워 저장하므로, 이 버전이 만든 task manifest는 이전 빌드가 모르는 필드를 갖는다(읽기는 그대로 된다).

**추가**

- `src/engine/mcp/McpProtocolSession.ts` — 프로토콜 버전 협상(미지원이면 `MCP_PROTOCOL_UNSUPPORTED`, 조용한 fallback 없음), `roots/list` 응답, progress/tools_changed/log 알림, `tools/list` 페이지네이션(페이지 예산·커서 반복 탐지·도구 수 상한), abort 시 `notifications/cancelled`. `sampling`은 광고하지 않고 이름으로 거부한다.
- `src/engine/mcp/McpZonePolicy.ts` — 서버별 불변 실행 영역과 교차 영역 declassification gate. local→internet은 비식별화·preview·승인이 모두 필요하고, 비밀값이 탐지되면 승인해도 거부한다. internet 영역은 broker가 없으므로 `MCP_ISOLATION_UNAVAILABLE`이며 host fallback을 만들지 않는다.
- `src/engine/capabilities/CapabilityRouter.ts` — 단계별 route 이력. 권한/전송 거부, 불확실한 mutation, browser selector 실패는 **더 강한 도구로 넘어가지 않고 단계를 끝낸다**. 시도·실패·후보 전환 모두 상한이 있다.
- `src/cowork/business/CoworkDelegationService.ts` — child scope는 parent와의 교집합이며 초과 요청은 잘라내지 않고 거부한다. 같은 artifact에 대한 동시 제안은 거부하고, ack 없는 취소는 성공이 아니라 `cancellation-incomplete`로 보고한다.

**변경**

- `McpStdioTransport.handleLine`이 서버가 시작한 요청·알림을 처리한다. 이전에는 `id`가 숫자가 아닌 모든 메시지를 버려서 `roots/list`에 영영 응답하지 않았고 progress 알림이 도착하지 않았다.
- `McpBridgeTools`가 관리형 서버 호출을 **lifecycle 시작 전에** 분류한다. 거부된 도구는 프로세스를 띄우지 않는다. 결과도 `validateMcpResult`를 통과해야 한다. 사용자 정의 서버는 pinned inventory가 없으므로 대상이 아니다(§11.2).
- `ToolExecutor`에 선택적 `capabilitySnapshot`이 생겼다. 있으면 실행 시점에 `executableToolNames`를 다시 확인하므로, provider schema에 없던 이름을 모델이 지어내도 거부된다.
- `CoworkPlanner`가 plan v2를 만든다: `dependsOn`, `candidateCapabilityIds`, 사용 불가 capability 단계 제거, `validateCoworkPlan`(순환·고아·중복·미해결 의존), `readySteps`, deterministic fallback. 제안 단계와 검증 단계를 분리했다.

**아직 아닌 것**

- `McpProtocolSession`·`CapabilityRouterSession`·`CoworkDelegationService`를 실제로 생성하는 런타임이 없다. `McpLifecycle`은 여전히 `McpClient`를 직접 쓴다.
- sidecar·VM·Job Object·Streamable HTTP·IPC 계약·Integrations UI는 미구현이다.

## 0.3.0 — 2026-08-06

Capability manifest layer (GUI_Plan 39 P0-01/P0-02, P1-03~P1-05)와 관리형 MCP operation 정책(GUI_Plan 38 MCP-G06/G07). **minor로 올린 이유**: `CoworkTaskPlanStep.status`에 `ready`/`waiting`/`cancelled`가 추가되어 저장된 task manifest에 이전 빌드가 모르는 값이 나타날 수 있다. 기존 manifest는 migration 없이 그대로 읽힌다.

**호환성에 영향 있는 변경**

- `CoworkTaskPlanStep`: 상태 3종 추가, `dependsOn`/`candidateCapabilityIds`/`selectedCapabilityId`/`progress`/`startedAt`/`finishedAt`/`errorCode` 선택 필드 추가. `CoworkTaskPlan.capabilitySnapshotRevision`도 선택 필드다.

**추가**

- `src/engine/capabilities/builtins/cowork.ts` — Cowork가 실행할 수 있는 12개 native 도구의 manifest. 노출 범위는 넓어지지 않았다(기존 allowlist와 동일한 집합).
- `src/engine/capabilities/CapabilityCompiler.ts` — manifest에서 Cowork allowlist를 유도하고 `ToolSpec.permission`과의 모순을 탐지한다.
- `src/engine/mcp/McpCapabilityPolicy.ts` — 관리형 MCP의 tool/operation 정책. 표에 없는 도구는 `MCP_OPERATION_UNCLASSIFIED`로 **실행되지 않는다**. Filesystem write/move, Playwright upload/evaluate, ImageSorcery config는 명시적 deny다.
- `src/engine/mcp/McpQueryDeidentifier.ts` — Context7 질문의 비식별화. 원문↔placeholder map은 반환하지 않으므로 로그·캐시·지원 번들에 남을 수 없다.
- `src/engine/mcp/McpResultValidator.ts` — MCP 결과의 항목/총량/base64 상한.
- `src/application/CapabilityAudit.ts` — 공통 audit record. 금지 패턴이 발견되면 기록을 조용히 버리지 않고 예외를 던진다.
- `src/cowork/business/CoworkPlanProgressReducer.ts` — runtime event → plan step.

**변경**

- `isToolAllowedForRunPurpose`가 manifest 집합과 기존 상수 **양쪽**을 요구한다. 상수는 한 릴리스 동안 deny-only fallback으로 남는다(계획 §4.3).
- `RouterScoring`의 점수식에서 determinism/cancellability/auditability의 부호를 계획 §10.2대로 되돌렸다. 세 항목이 감점으로 들어가 있어, 위험이 같다면 덜 결정적이고 취소·감사가 어려운 후보가 더 높은 점수를 받았다.
- routing 점수는 0~5 정수이며 validator가 범위를 강제한다. 이전의 0~1 실수 값은 모든 항을 0에 가깝게 만들어 사실상 `priority`만으로 정렬되게 했다.
- `ExternalTransferGate`: hard deny가 `TRANSFER_SECRET_BLOCKED`를 반환한다(이전에는 `TRANSFER_DIGEST_MISMATCH`). 문자열 redaction이 `$1`을 그대로 출력해 서로 다른 비밀값이 같은 digest를 만들던 문제도 고쳤다.

**아직 아닌 것**

- capability layer를 소비하는 곳은 `ToolVisibilityPolicy` 하나다. `ToolExecutor` availability 강제, Provider schema projection, Integrations UI, health/grant 저장소는 연결되지 않았다.
- MCP operation 정책은 실제 bridge 호출 경로에 아직 연결되지 않았다.

## 0.2.1 — 2026-08-05

PPTX/XLSX export를 MCP sidecar 위임에서 **인프로세스 생성**으로 옮겼다(GUI_Plan 40). 저장 포맷과 도메인 계약은 그대로이므로 patch다. 제공 형식 목록(`EXPORT_FORMATS_BY_KIND`)도 변하지 않았고, 바뀐 것은 그 형식을 무엇이 만드느냐다.

**추가**

- `src/cowork/office/ooxmlZip.ts` — ZIP 컨테이너 작성기(CRC-32, local/central 헤더, deflate 또는 store). 의존성 추가 없음.
- `src/cowork/office/ooxmlValidator.ts` — 커밋 전 검사: PK magic, 필수 파트, 금지 파트(`externalLinks`/`connections`/`vbaProject`/`oleObject`), 외부 관계(`TargetMode="External"`, 원격 Target).
- `src/cowork/document/export/pptxExport.ts`, `xlsxExport.ts` — 문서 → 슬라이드 / 시트.

**변경**

- `AGENT_RENDERED_EXPORT_FORMATS`에 `pptx`/`xlsx` 추가, `MCP_RENDERED_EXPORT_FORMATS`는 빈 배열이 됐다(라우팅 seam으로 유지).
- `BUILTIN_MCP_CATALOG`와 `BUILTIN_MCP_CAPABILITIES`에서 `ppt-mcp`/`excel-mcp` 제거. 이들이 가리키던 `connect-mcp-ppt`/`connect-mcp-excel`은 패키징이 만든 적 없는 명령이라, 해석되면 PATH에 우연히 있는 것이 실행됐을 것이다.
- XLSX 셀은 전부 inline string이며 `=`/`+`/`-`/`@`로 시작하면 아포스트로피를 덧붙인다(수식 주입 차단).

**영향**

- Office 설치·COM 등록·대화형 세션·sidecar 바이너리 없이 동작한다. 네트워크도 쓰지 않는다.
- 이미지는 파일에 포함되지 않고 이름만 표시된다. 텍스트 마크(굵게/기울임/링크)는 평문으로 평탄화된다.
- 실제 PowerPoint/Excel에서 열어본 검증은 하지 않았다(구조 검증과 파트 단위 판독까지만).

## 0.2.0 — 2026-08-04

**minor로 올린 이유**: 기존 이벤트 `reject`의 도착 상태가 바뀌었다. 저장된 매니페스트는 그대로 읽히지만 상태 머신의 관찰 가능한 의미가 달라졌으므로 patch가 아니라 minor로 표시한다.

작업 상태 머신을 1회성에서 이어지는 대화로 바꾼 릴리스다. Cowork의 UI는 채팅인데 상태 머신은 그렇지 않아서, 제안을 적용하면 그 스레드가 끝나고 거부하면 입력이 잠기는 모순이 있었다(`Report/cowork-functional-audit-2026-08-04.md`).

**호환성에 영향 있는 변경**

- `CoworkTaskEvent`에 `new_instruction` 추가. `waiting`/`paused`/`completed`/`failed` → `running`으로 전이한다. `cancelled`는 의도적으로 종결 상태로 남는다.
- `waiting` + `reject`의 도착 상태를 `running` → **`queued`**로 변경. `running`은 동시 실행 슬롯을 점유하는데(`occupiesSlot`) 거부 직후에는 실제로 실행 중인 것이 없어, 거부를 반복하면 프로젝트의 슬롯(기본 3개)이 아무 일도 하지 않는 작업으로 고갈될 수 있었다.
- `transitionWithSlot`의 슬롯 사전 검사 대상에 `new_instruction` 추가.

**동작 변경 (계약 아님)**

- `pause`가 해당 작업의 run/job을 실제로 중단한다. 이전에는 상태만 바뀌고 provider 호출이 계속되어 토큰이 소모됐고, run이 끝나도 작업이 `paused`라 완료 전이가 조용히 무시됐다. `resume`은 중단된 run을 잇는 대신 새 run을 시작한다.
- 콜백이 없는 이미지 액션 도구(`cowork_image_generate`/`edit`/`analyze`)는 등록되지 않는다. 이전에는 항상 등록되고 항상 실패했다.
- 시스템 프롬프트의 도구 가이드와 capability 규칙이 실제 등록된 도구 목록에서 파생된다.

## 0.1.1 — 2026-08-03

Cowork patch release. The version is synchronized with `package.json` and
`src/cowork/version.ts`; no compatibility-breaking domain contract changes
are introduced.

- Added the implementation plan for PPTX/XLSX MCP sidecar installation,
  activation, Office preflight, packaging, output validation, and release gates.
- Recorded the current Office export bridge as not release-ready until the
  packaged sidecar and runtime health gates are implemented.

## 0.1.0 — 2026-07-30

Cowork 독립 버전 관리 시작. 기존 구현을 0.1.0으로 확정한 것이며, 이 릴리스 자체가 기능을 바꾸지는 않는다.

**포함된 범위 (0.1.0 시점의 Cowork)**

- 도메인/저장: Project → Task → Artifact → Revision → Proposal, atomic write, file lock, 복구, 마이그레이션 프레임워크
- 문서: `CoworkDocumentV1` AST, Markdown/HTML/DOCX import(공통 sanitizer 경유), Markdown/HTML/PDF/DOCX export, 구조화 proposal과 부분 적용
- 이미지: `ImageCanvasDocumentV1`, Fabric 캔버스, provider capability gate, 명시적 원격 전송 동의, candidate 갤러리 선택, PNG/JPEG/WebP export
- 보안: asset containment(`lstat`/`realpath`/해시 재검증), `connect-asset` capability 토큰, import 살균
- 도구: `cowork_document_*` / `cowork_image_*`, `ToolVisibilityPolicy` 기반 runPurpose 필터링

**버전 관리 인프라 (이번 변경)**

- `package.json.coworkVersion` → `src/cowork/version.ts` 동기화
- 프로젝트 매니페스트에 `coworkVersionCreated` / `coworkVersionUpdated` 기록 (선택 필드, 기존 프로젝트와 호환)
- 진단 대화상자와 지원 번들에 Cowork 버전 노출

**알려진 제한**

- connected folder가 도구 scope에 연결되지 않음
- component / E2E 미실행, clean VM 검증 미완료
