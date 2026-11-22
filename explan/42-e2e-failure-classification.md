# 42. E2E 간헐 실패 — 원인 구분 계측과 외부 분석 검증 (2026-08-09)

## 1. 이 문서가 다루는 것

전체 E2E 스위트가 매번 **다른 1건**으로 붉어진다. 모든 spec이 단독으로는 통과한다.
[explan/36 §5](36-repeat-verification-and-e2e-teardown-root-cause.md)가 이 중 worker
크래시 축을 깊이 조사해 "앱 결함 아님"까지 확정하고 원인은 미확정으로 남겼다.

이 문서는 그 뒤에 온 두 가지를 다룬다.

1. 외부 분석 두 건이 제시한 원인 6개를 **코드와 실측에 대조한 결과**.
2. 두 기전을 실제로 갈라내는 **구분 규칙과 그것을 실행하는 계측**.

이 문서는 원인을 확정하지 **않는다**. 확정에 필요한 것이 무엇인지까지만 적는다.

## 2. 구분을 막고 있던 것 — 폴링 헬퍼가 마감에 던지지 않는다

[`execution-log.spec.ts:83-90`](../desktop/test/e2e/execution-log.spec.ts#L83-L90):

```ts
async function waitUntil(predicate, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return true;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  return false;                     // ← 던지지 않는다
}
```

`waitForKind`도 같다 — 마감이 지나면 그때까지 읽은 항목을 그대로 반환한다.

따라서 **시간 초과가 타임아웃으로 보이지 않는다.** §17.2가 30초 예산을 넘기면
`Test timeout` 이 아니라 `expected false to be true`가 뜬다. 이것이 "고정 대기 탓"과
"worker crash 탓"이 계속 뒤섞인 구조적 이유다.

가르는 축은 duration이다. 마감까지 버틴 폴링은 예산을 다 쓴 뒤에 실패하므로, 같은
assertion이라도 30초 뒤 실패면 마감이고 2초 뒤 실패면 진짜 결함이다.

## 3. 구분 규칙

| 기전 | 리포터 서명 | 정확도 |
| --- | --- | --- |
| **A** 하니스 fail-fast | `worker process exited unexpectedly (code=3221226505)` · duration 0ms | 정확 |
| **B1** 테스트 예산 | `status: "timedOut"` | 정확 |
| **B2** expect/locator 예산 | `Timeout: Nms` · `Timeout Nms exceeded` | 정확 |
| **B3** 폴링 마감 | assertion + duration ≥ 25s | **추정** |
| **C** assertion | 그 외 | 정확 |

B3만 추정이고, 출력에 `(heuristic)`으로 표시된다.

Playwright 1.62의 실제 문구는 채집해서 넣었다. 처음 쓴 `Timed out Nms waiting for`는
**현재 어느 형식과도 맞지 않는 옛 문구**여서 B2를 통째로 놓쳤다(1차 검증에서 C로 오분류).

```text
expect(locator).toBeVisible() failed … Timeout: 1000ms
expect(locator).toHaveCount(expected) failed … Timeout:  1000ms
TimeoutError: locator.waitFor: Timeout 1000ms exceeded.
Call Log: - Timeout 500ms exceeded while waiting on the predicate
```

## 4. 증거를 버리고 있던 설정

| 사실 | 근거 |
| --- | --- |
| 로컬은 trace가 한 번도 생기지 않음 | `retries: 0` + `trace: "on-first-retry"` |
| `test-results/`는 실행 시작마다 삭제 | Playwright 기본 동작 |
| `playwright-report/`는 끝에 덮어씀 | 리포터 기본 동작 |
| 기계 판독 기록 없음 | JSON 리포터 미설정 |

조사 시점에 남아 있던 것은 `.last-run.json`의 `{"status":"passed"}` 하나였다. 붉은 회차의
기록을 그 다음 초록 회차가 지운 것이다. **이것이 유일한 병목이었다.**

## 5. 붙인 계측

| 조각 | 파일 | 하는 일 |
| --- | --- | --- |
| 실행별 JSON 리포트 | `desktop/playwright.config.ts` | `e2e-runs/<runId>/results.json` |
| 분류기 | `desktop/scripts/e2e-report.mjs` | 기전 판정 · 실패 아티팩트 보존 · 최신 20회 유지 |
| 래퍼 | `desktop/scripts/run-e2e.mjs` | runId 고정 · 결과와 무관하게 분류 실행 · **종료 코드 그대로 통과** |

설계상 지킨 것 둘:

- **분류기는 판정을 바꾸지 않는다.** 무엇을 찾든 exit 0이다. 게이트는 Playwright의 종료
  코드이고, 붉은 회차를 초록으로 만들 수 있는 보고 스크립트는 없느니만 못하다.
- **trace는 기본 off.** explan/36 §5.3이 디버거 부착이 이 스위트의 타이밍을 바꾼다는 것을
  측정했다(240s→281s, 부착 8회 중 재현 0). 매 테스트 트레이싱은 측정 대상 자체를 흔든다.
  분류에 trace는 필요 없다. `CONNECT_E2E_TRACE=1`로 켠다. CI는 `retries: 1`이라
  `on-first-retry`가 공짜이므로 그대로 둔다.

### 5.1 검증

실패 8종을 **실제로 일으켜서** 확인했다(임시 spec `__classifier-probe`, 검증 후 삭제).

```text
[C]  plain assertion, fast                4ms
[B2] locator assertion budget             budget 1000ms
[B2] toHaveCount budget                   budget 1000ms
[B2] waitFor budget                       budget 1000ms
[B2] expect.poll budget                   budget  500ms
[B1] test budget                          3006ms, status=timedOut
[B3] assertion after a full polling budget 26.0s  (heuristic)
[A]  worker dies                          exit 3221226505 (0xC0000409)
```

8/8 정확. 추가로 확인한 것: 초록 회차 exit 0 · 실패 회차 exit 1(종료 코드 통과) ·
27→20 정리 · 테스트에 귀속되지 않는 run-level 오류도 별도 출력(worker가 테스트를 집기
전에 죽는 경우가 여기로 온다).

## 6. 외부 분석 6개 주장의 검증

| # | 주장 | 판정 |
| --- | --- | --- |
| 1 | a11y Cowork의 500ms 고정 대기 | **사실** ([a11y.spec.ts:112](../desktop/test/e2e/a11y.spec.ts#L112)). 단 0ms 실패를 설명하지 못하고, explan/36이 실제 관측한 a11y 크래시는 고정 대기가 **없는** `:89`였다. 냄새는 맞으나 원인 근거는 없다 |
| 2 | redaction의 5초 고정 대기가 플레이크 원인 | **사실이나 방향이 반대.** 대기 뒤 단언이 [`toHaveCount(0)`](../desktop/test/e2e/execution-log.spec.ts#L250)이라 **덜 기다리면 거짓 통과**지 실패가 아니다. 그 테스트의 실제 시간 노출은 [:244의 `getByRole("alert")` 10초 예산](../desktop/test/e2e/execution-log.spec.ts#L244)이다 → false-green 위험이지 플레이크 원인이 아니다 |
| 3 | §17.2의 정리가 불완전 | **사실, 실제 결함.** 278/279/283/284 중 하나라도 던지면 [:286 `first.close()`](../desktop/test/e2e/execution-log.spec.ts#L286)를 못 거치고, 바깥 finally는 `launched = undefined`로 afterEach 안전망까지 끈다. 증폭 요인 — **§7.5에서 수정** |
| 4 | `0xC0000409`는 fail-fast, 죽는 것은 worker | **사실** — explan/36 §5 증거 B·E·F·G와 일치. 새 정보는 없다 |
| 5 | NASCA 보안 DLL이 주입됨 | **독립 확인함** — §7.1 |
| 5b | "전체 스위트가 hook 경계를 더 많이 지나서 실패한다" | **반증** — explan/36 증거 G의 크래시 한 건은 스위트의 **첫 테스트**였다. "항상 테스트 사이"는 실행당 사건이지 스위트 길이에 비례하지 않는다 |
| 6 | Node 24(로컬) vs 22(CI) | 버전 차이는 사실(`v24.15.0` / [ci.yml:44](../.github/workflows/ci.yml#L44)). 단 explan/36 증거 H의 상류 선례(nodejs/help#5119)가 **Node 22 건**이므로 22로 맞추는 것은 재현성 조치이지 수정이 아니다 |
| 7 | 잔여 3.5GB · 고아 electron 5개 | **부분적** — §7.3 |

## 7. 새로 측정한 것

### 7.1 NASCA 주입 — 확인

평범한 `node -e` 프로세스가 모듈 43개 중 3개를 `C:\Windows\pcdrm`에서 적재한다.
`electron.exe`도 42개 중 같은 3개다.

```text
NSCCOR0364.DLL · NBID64.dll · NFD0164.dll
```

해당 디렉터리에 `nasca64.sys`를 포함해 85개 파일이 있다. explan/36은 이 축을 고려하지
않았다. 지금까지 나온 가설 중 증거와 가장 정합한다 — 증거 D(WER 우회)와 증거 E(예외 디스패치
우회)는 커널/후킹 계층의 fail-fast에서 자연스럽다.

**그러나 확정은 아니다.** 주입 사실과 크래시 사이의 인과를 잇는 native call stack이 없다.
explan/36 §5.4의 "덤프 없이는 더 좁힐 수 없다"는 그대로 유효하다.

### 7.2 문서 확장자별 I/O 지연 — 기각

NASCA가 문서 유형을 후킹한다면 기전 B(시간 초과)까지 한 원인으로 설명할 수 있다. 대조군을
확장자로 두고 TEMP에서 4KB 파일 쓰기+읽기+삭제 120회씩 측정했다.

```text
jsonl 1.42 · txt 1.28 · docx 1.27 · pptx 1.31 · xlsx 1.28 · pdf 1.31   (ms/op)
```

확장자 효과 없음. NASCA 가설은 기전 A에 국한되고 **기전 B를 설명하지 못한다.**

(한계: PowerShell 프로세스에서 측정했다. 앱 안에서의 동작이 다를 가능성은 배제하지 못한다.)

### 7.3 TEMP 잔여물의 연대 — 과거 잔해

`connect-e2e-*` 455개(data 270 / ws 185), 고아 electron 프로세스 **0개**.

| 생성일 | 07-31 | 08-01 | 08-02 | 08-06 | 08-07 | 08-09 |
| --- | --- | --- | --- | --- | --- | --- |
| 개수 | 88 | 50 | 141 | 128 | 30 | 18 |

**437/455가 08-07 teardown 수정(explan/36 §4) 이전**이다. 진행 중인 누수가 아니라 과거
잔해다. explan/36은 이미 자원 누적을 기각했다 — 크래시 한 건이 스위트의 첫 테스트에서 났다.

## 7.4 계측이 잡은 첫 붉은 회차 — 기전 B (2026-08-09)

전체 스위트 4회를 계측으로 돌렸다.

| 회차 | 결과 |
| --- | --- |
| 10:13 | 71 passed |
| 10:17 | 71 passed |
| **10:22** | **70 passed · 1 failed → [B3]** |
| 10:27 | 71 passed |

```text
[B3] polling deadline (inferred from duration)  (heuristic)
    test    : execution-log.spec.ts:262 › §17.2: level·maxTotalMiB가 재시작 후에도 복원되고…
    evidence: assertion failed after 43.7s
    error   : Error: 재시작 후 런도 같은 설정으로 돌아야 한다
```

### 단독 반복은 전부 통과한다 — 횟수

외부 분석이 남긴 반복 실행 로그(`.tmp/node-e2e-diag/`, 커밋 대상 아님)를 읽었다. 내가 돌린
것이 아니므로 로그가 말하는 것만 적는다.

| 대상 | 결과 |
| --- | --- |
| a11y Cowork 단독 | 50/50 통과 |
| §17.2 단독 | 20/20 통과 |
| redaction 단독 | 30/30 통과 |
| 전체 스위트 (Node 22) | 71 통과 |
| 전체 스위트 (Node 24, 덤프 부착) | 71 통과 |

worker 크래시는 이 로그 전부에서 0건이다. **실패 증거는 여기에도 없다** — 계측 이전 실패를
분류할 수 없다는 판단은 그대로다. 다만 "단독으로는 통과"가 100회 규모로 뒷받침되고, 실패가
전체 스위트에서만 나온다는 사실이 굳는다. 개별 테스트의 결정적 결함이 아니라는 뜻이다.

**추정 라벨이 오류 문구로 확증됐다.** 그 메시지는 `waitUntil` 마감 뒤의 단언
([execution-log.spec.ts:297](../desktop/test/e2e/execution-log.spec.ts#L297))이고, 43.7초 중
30초를 그 폴링이 썼다. duration 휴리스틱과 독립적인 증거다.

의미가 두 가지다.

1. **이번 실패는 기전 A가 아니다.** 4회 중 worker 크래시는 0회였다. "움직이는 실패"를
   전부 explan/36의 미확정 크래시로 돌리던 설명이 최소한 일부는 틀렸다.
2. 이 단언은 **두 사실을 한 불리언으로 뭉갠다** — (1) 두 번째 런이 기록되었는가,
   (2) 복원된 설정으로 돌았는가. 앞이 거짓이면 타이밍이고, 뒤가 거짓이면 §17.2가 잡으려는
   실제 결함이다. `expected false to be true` 한 줄로는 구분할 수 없다.

그래서 단언 메시지에 관측값(`run-start N→M`, 마지막 summary)을 실었다. 검증 내용은 그대로다.
다음 실패가 스스로 답한다. (spec 9/9 통과 확인.)

## 7.5 계측을 쓴 결과 — 결함 3건 수정 (2026-08-09)

계측이 붙자 조사가 아니라 수리가 가능해졌다. 세 건을 닫았다.

**(1) §17.2의 정리 누락** (§6-3). 첫 앱을 try 안에서만 닫고 바깥 finally에서는
`launched = undefined`만 했다 — 그 대입은 파일 수준 `afterEach`의 안전망을 끄는 일이기도
해서, 첫 앱의 단언이 던지면 Electron 프로세스와 임시 디렉터리가 통째로 남았다. 두 앱을
바깥 finally에서 소유자 순서대로 닫는다. `first.close()`는 두 번 불러도 안전하다 — 끊긴
앱에서 `close()`는 디렉터리 제거로 흘러가고 `rm`은 `force`다.

**(2) redaction의 고정 5초** (§6-2). 뒤따르는 단언이 `toHaveCount(0)`이라 덜 기다리면
**거짓 초록**이 된다. `Composer.handleSend`가 `window.confirm(...) === false`에서
`setMessage("")` 전에 early return하는 것을 근거로, 확인 대화상자가 떴고 취소됐다는
**긍정 사실**로 바꿨다. composer가 텍스트를 그대로 들고 있다는 단언도 함께 둔다.

**(3) 새로 드러난 결함 — `getByRole("alert")`의 폭.** (2)를 고치고 돌리자 그 앞줄이
strict mode violation으로 깨졌다.

```text
1) <span role="alert" aria-label="연결 끊김" class="title-bar__disconnected">
2) <div role="alert" class="composer__notice composer__notice--secret">
```

`TitleBar.tsx:110`이 `provider && !provider.connected`일 때 **같은 role**을 띄운다.
`useProviderStatus`는 연결 테스트가 **결론난 뒤에** dispatch하므로, 자격증명 없이 도는
스위트에서 그 결론은 반드시 오고 시점만 회차마다 다르다. 즉 이 줄은 provider 응답 속도에
걸린 동전 던지기였다 — spec 자신의 주석이 "한 번은 18초, 다음엔 30초"라고 적어 둔 그
변동이 여기에도 걸려 있었다. 선택자를 비밀값 알림으로 좁혔다.

이것은 기전 A도 B도 아닌 **세 번째 축**이다: 넓은 선택자 + 비동기 상태. 다른 unqualified
`getByRole("alert")`는 전부 컴포넌트 테스트(jsdom, TitleBar 없음)라 노출되지 않는다.

**(4) a11y의 고정 500ms.** 상태 대기로 바꿨다. 첫 시도에서 `.cowork-tab__layout`을
기다렸는데 이 스위트는 프로젝트를 만들지 않아 그 갈래가 **영영 오지 않는다** — 30초를
넘겨 실패했다. 계측이 그 회귀를 `[B2] budget 30000ms, gave up after 32148ms`로 정확히
집어냈다. 자기 검증이 된 셈이다. `.cowork-tab__layout, .cowork-tab__empty` 합집합을
긍정으로 기다린 뒤 로딩 갈래 이탈까지 확인하도록 고쳤다.

수정 후 전체 스위트 71/71.

## 8. 현재 판정

**확정**

- 두 기전은 리포터 서명 하나로 갈린다(§3). 계측으로 자동화됐다(§5).
- 기전 A는 앱 결함이 아니다(explan/36 증거 F).
- 기전 B의 위치는 고정 대기가 아니라 폴링 예산과 expect 예산이다(§2, §6-2).
- NASCA 모듈은 node.exe와 electron.exe 양쪽에 실제로 주입된다(§7.1).
- **기전 B가 실재한다** — 계측 4회 중 1회, §17.2가 폴링 마감으로 실패했다. 오류 문구가
  duration과 독립적으로 확증한다(§7.4). "전부 worker 크래시"는 틀렸다.

**기각**

- 문서 확장자 기반 I/O 지연(§7.2).
- "전체 스위트가 hook을 더 많이 지나서"(§6-5b).
- 자원 누적이 현재의 원인이라는 설명(§7.3).

**미확정**

- 무엇이 `__fastfail`을 내는가. NASCA가 가장 유력하나 native stack이 없다.
- §17.2의 폴링 마감이 **타이밍인지 설정 복원 실패인지**. 단언이 두 사실을 뭉개고 있었다.
  메시지에 관측값을 실었으므로 다음 발생이 답한다(§7.4).
- 이번 세션 초반에 관측된 세 실패(a11y Cowork / §17.2 / redaction)가 각각 A인지 B인지.
  그 기록은 덮어써져 **말할 수 없다.** 계측 이후의 회차만 판정 가능하다.
- A와 B의 상대 빈도. 계측 표본은 4회뿐이고(A 0회 · B 1회), explan/36의 A 발생률
  ~20%(15회 중 3회)와 합치기에는 표본이 작다. **수치를 주장하지 않는다.**

## 9. 다음 단계

1. 붉은 회차가 나올 때마다 `e2e-runs/<runId>/classification.md`를 읽는다. 표본이 쌓이면
   A/B 분포가 나온다.
2. §17.2가 다시 B로 실패하면 새 메시지가 타이밍/복원 실패를 갈라 준다. 타이밍이면 폴링
   예산을, 복원 실패면 제품 쪽을 본다.
3. A가 다시 나오면 NASCA 없는 환경과의 비교가 다음 갈림길이다. 그 전까지 `retries: 1`이
   CI에서 흡수한다.
4. ~~E2E spec은 typecheck를 받지 않는다~~ — **수정함**. 구멍은 E2E보다 넓어서
   `desktop/test/` **전체**가 검사를 받지 않았다. `include`에 `test`를 넣자 40건이 떴고
   (e2e 20 · unit 18 · component 2) 전부 해소했다. 그중 둘은 테스트가 거짓 대상을 만들고
   있던 실제 결함이다 — 상세는
   [gui_replace/25 §8.3](../gui_replace/25-full-function-and-wiring-audit-2026-08-09.md).

## 10. 2026-08-10 점검 — 기전 B의 새 축(부팅 스톨)과 증거 구멍 2개

붉은 회차 2건이 하루에 나왔고, 그중 하나만 기록이 남았다. 그 비대칭 자체가 발견이었다.

### 10.1 기록된 회차 — 부팅 스톨, 백지 창

`e2e-runs/2026-08-10T03-52-42-909Z`: 77 pass · 1 fail, [B2]. 실패 지점은 테스트 본문이
아니라 **beforeEach의 앱 기동 대기**다(`editor-language-services.spec.ts:42`,
`.app-body` 30초 소진). 보존된 스크린샷이 결정적이다 — **완전한 백지**. BootSplash의
"CONNECT Code" 텍스트도, 웰컴 화면도, 에러 UI도 없다. 배경색은 칠해졌으므로 CSS는
도착했고, React 콘텐츠가 0이다.

이것이 가르는 것: §7.4의 [B3](§17.2 폴링 마감)와 이번 [B2]는 둘 다 기전 B지만 축이
다르다. 저쪽은 *동작 중* 지연이고 이쪽은 *기동* 스톨이다. 백지 30초는 "느린 마운트"
보다는 번들 미실행/모듈 스코프 throw/커밋 차단 중 하나인데, **콘솔을 아무도 듣지
않아서** 셋을 가를 수 없었다.

### 10.2 기록되지 않은 회차 — 증거 구멍 1: `--reporter`

같은 날 전체 스위트에서 `code-pane-tabs.spec.ts:174`가 붉었으나 `e2e-runs`에 없다.
호출이 `npx playwright test --reporter=line`이었기 때문이다 — CLI `--reporter`는 설정
리포터 목록을 **대체**하므로 JSON 증거 리포터가 조용히 빠진다. §4가 "유일한 병목"이라
부른 증거 유실이 다른 문으로 재발했다.

**수정**: `run-e2e.mjs`가 `--reporter`를 전달하지 않고 경고와 함께 무시한다. 설정에
`list`가 이미 있어 콘솔 출력은 잃지 않는다. (직접 `npx playwright test`를 부르는 것은
막을 수 없다 — 래퍼를 쓰라는 것이 규칙이고, 래퍼는 이제 그 규칙을 스스로 지킨다.)

### 10.3 증거 구멍 2: 부팅 스톨은 벙어리로 죽는다

`launch.ts`는 콘솔·pageerror를 청취하지 않았다. 백지 창 실패의 유일한 증거가
스크린샷 한 장이었던 이유다.

**수정**: `launchApp`이 두 경로(소스·패키지) 모두에서 렌더러 콘솔/pageerror를 창별
바운디드 버퍼(40줄)로 청취하고, 신설 `waitForAppBody()`가 타임아웃 시 관측값을 실어
던진다 — `readyState`, `#root` 자식 수(0 = React 미커밋), 보이는 셸(boot-splash 등),
콘솔 꼬리. 맨몸 `.app-body` 대기 24곳(11개 spec)을 전부 이걸로 바꿨다.

**반증**: 일회용 probe(1ms 타임아웃)로 catch 경로를 강제해 확인 —
`readyState=complete, #root children=1, visible shells=[boot-splash]` + 콘솔 꼬리가
실제로 실렸다. probe는 삭제.

### 10.4 증거 채널 확장 (2026-08-10 2차)

§10.3 이후에도 남아 있던 침묵 구간을 닫았다.

| 채널 | 이전 | 이후 |
| --- | --- | --- |
| 메인 프로세스 stdout/stderr | dev: 아무도 안 들음 · packaged: `stdio:"ignore"`로 폐기 | 두 경로 모두 launch별 200줄 링 버퍼 + `e2e-runs/<runId>/main-process.log`에 timestamp 붙여 append |
| Chromium 렌더러 진단 | `ELECTRON_ENABLE_LOGGING` 미설정(CI만 설정) | launch env에 설정 — 리소스 로드 실패·GPU/OOM kill이 메인 stderr로 나와 위 채널에 잡힘 |
| 청크 로드 실패 | 침묵 (`console`/`pageerror` 어느 쪽에도 안 나올 수 있음) | `requestfailed` 청취 — 백지 창의 최유력 후보(진입 청크 미도착)가 이제 이름을 남긴다 |
| 렌더러 크래시 | "모든 locator가 타임아웃"으로만 보임 | page `crash` 이벤트 청취 |
| CPU 경합 가설 | 검증 수단 없음 | `waitForAppBody` 실패 시점에 **일회성 프로세스 census**(electron/CONNECTCode/node 개수)를 오류에 동봉 — 매 launch 측정은 초록 회차에 비용만 내므로 실패 시점 한정 |

`main-process.log`는 append 방식이다 — 프로세스가 죽어도 마지막 줄이 남는 것이
목적이므로 버퍼링하지 않는다. **기준선 측정**: 초록 전체 회차(82/82)의 메인 로그
386줄에 error/fail/crash/gpu가 0건. 빨간 회차의 로그에서 나오는 것은 무엇이든
신호다.

**반증**: probe(1ms 타임아웃)로 4채널 전부 확인 — renderer state, 콘솔 꼬리,
메인 로그 꼬리(`[main:err] …INFO:CONSOLE…`), census(`electron.exe=10, node.exe=3`)가
오류 메시지에 실렸고 `main-process.log`가 runId 폴더에 남았다. probe 삭제.

### 10.5 기전 A의 남은 증거 — WER 덤프 (opt-in, 미실행)

explan/36 §5.4의 "덤프 없이는 더 좁힐 수 없다"를 실행 가능한 절차로 만들었다:
`desktop/scripts/enable-crash-dumps.ps1`. WER LocalDumps를 HKCU에 등록해
node.exe/electron.exe/CONNECTCode.exe의 fail-fast에서 풀 덤프를 남긴다.
`-Verify`가 **실제 `RaiseFailFastException`(기전 A와 같은 0xC0000409)**을 자식
프로세스에서 일으켜 파이프라인 전체를 검증한다 — HKCU가 안 먹는 머신이면 그
자리에서 드러나고 `-Machine`(HKLM, 관리자)으로 폴백한다.

**머신 레벨 레지스트리 변경이라 하네스가 켜지 않는다.** 사람이 결정해서 돌리는
스크립트다. 이 문서 작성 시점에 실행되지 않았다. 덤프가 잡히면 다음 질문은
하나다: faulting stack에 NSCCOR0364/NBID64/NFD0164(§7.1)가 있는가.

### 10.6 표본 갱신

계측 이후 전체 스위트: 6회 중 붉음 2회 (§7.4의 4회 + 오늘 2회 — 단 오늘 1회는
`--reporter`로 미기록). 기전 A(worker 크래시)는 여전히 계측 표본에서 **0회**다.
관측된 실패 축은 전부 B(시간)이고, 이번에 부팅 스톨이라는 하위 축이 추가됐다.
다음 부팅 스톨은 §10.3의 메시지가 스스로 답한다.

## 11. 관련 문서

- [explan/36 §4·§5](36-repeat-verification-and-e2e-teardown-root-cause.md) — teardown 행업 확정, worker 크래시 조사
- [gui_replace/25](../gui_replace/25-full-function-and-wiring-audit-2026-08-09.md) — C-5
- [source-revision.md](../source-revision.md) — 변경 이력
