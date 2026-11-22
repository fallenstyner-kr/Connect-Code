# 36 — 기능별 반복 실행 검증, E2E teardown 행업 근본 원인, 잔여 worker 크래시 조사 (2026-08-07)

## 1. 이 문서가 다루는 것

세 가지다.

1. **개별 기능별 실행 테스트를 각 3회 이상 반복**해 플레이크 없이 재현되는지 검증 (§3).
2. explan/35가 "해결하지 못했다"로 기록한 E2E worker teardown 타임아웃의 **근본 원인 규명과 수정** (§4).
3. 수정 후에도 남은 **간헐적 worker 크래시**의 조사 (§5).

결론 세 줄:

- teardown 행업은 **원인이 규명되고 수정·검증되었다**. 원인은 앱이 아니라 테스트
  하니스의 kill 순서였다. 수정 후 전체 스위트 19회 중 **teardown 타임아웃 0회**
  (수정 전 100%).
- 잔여 worker 크래시는 **원인을 확정하지 못했다.** 다만 여러 후보를 증거로
  기각했고, 앱 결함이 아님은 확정했다. §5.4에 확정/기각/미확정을 분리해 적었다.
- 조사 과정에서 **어제 내가 넣은 수정 안의 별개 결함**(죽은 PID에 `taskkill /T`)을
  발견해 고쳤다 (§6).

**이 문서의 이전 판에 대한 정정 두 가지**는 §7에 적었다.

## 2. 실행 방법 (재현 절차)

전부 동일 머신·동일 커밋. E2E는 매 실행 전 `electron.exe`를 전부 종료해 누수
측정 기준선을 0으로 만들었다.

```text
vitest 4종 × 3회   : (cd desktop && npx vitest run --config <cfg>)
E2E 스펙 11개 × 3회 : (cd desktop && npx playwright test test/e2e/<spec>)
전체 스위트 × 19회  : (cd desktop && npx playwright test)
기록: 종료 코드 / 소요 시간 / "Worker teardown"·"worker process exited" 유무 /
      실행 후 잔존 electron.exe 수
```

환경: Node v24.15.0, Playwright 1.62.0, Windows 11 Pro 26200.

## 3. 반복 실행 결과 (수정 전, 45회)

45회 전부 완료. **플레이크가 하나도 없다** — 모든 대상이 3회 모두 같은 결과를
냈고, 실패하는 두 스펙조차 소요 시간 ±1초·누수 개수가 정확히 일치했다. 남은
문제가 무작위 플레이크가 아니라 **결정적 메커니즘**임을 이 표가 알려줬고, 그것이
§4 규명의 입구가 되었다.

| 대상 | 3회 결과 | 소요(초) | teardown 에러 | 잔존 electron.exe |
| --- | --- | --- | --- | --- |
| unit (607 tests) | 3/3 exit 0 | 11·12·11 | — | — |
| component (109) | 3/3 exit 0 | 11·10·10 | — | — |
| contract (20) | 3/3 exit 0 | 6·6·6 | — | — |
| security (5) | 3/3 exit 0 | 5·6·5 | — | — |
| e2e a11y (7) | 3/3 exit 0 | 25·26·25 | 없음 | 0·0·0 |
| e2e code (6) | 3/3 exit 0 | 23·23·24 | 없음 | 0·0·0 |
| **e2e code-chat-roundtrip (9)** | **3/3 exit 1** | **128·127·128** | **3/3** | **20·20·20** |
| e2e code-pane-tabs (7) | 3/3 exit 0 | 25·24·25 | 없음 | 0·0·0 |
| e2e cowork-document (5) | 3/3 exit 0 | 18·20·20 | 없음 | 0·0·0 |
| e2e cowork-image (4) | 3/3 exit 0 | 17·17·16 | 없음 | 0·0·0 |
| **e2e crash-recovery (7)** | **3/3 exit 1** | **111·110·111** | **3/3** | **15·15·15** |
| e2e editor-language-services (4) | 3/3 exit 0 | 22·22·22 | 없음 | 0·0·0 |
| e2e perf-baseline (2) | 3/3 exit 0 | 10·9·10 | 없음 | 0·0·0 |
| e2e permission-mode (4) | 3/3 exit 0 | 15·15·15 | 없음 | 0·0·0 |
| e2e sec (6) | 3/3 exit 0 | 19·19·20 | 없음 | 0·0·0 |

실패하는 두 스펙도 **테스트 자체는 전부 통과**했다(9 passed, 7 passed). 실패는
teardown에서만 났다. 누수 개수도 산술이 맞는다 — 앱 인스턴스 하나가 남기는 고아가
5개이고, chat-roundtrip에서 run을 시작하는 테스트가 4개(=20), crash-recovery에서
dirty 스태시를 남기는 테스트가 3개(=15)다.

## 4. teardown 행업 — 근본 원인 (확정)

### 4.1 증상 (explan/35 시점)

전체 스위트에서 모든 테스트가 통과 표시된 뒤
`Worker teardown timeout of 60000ms exceeded.` → 종료 코드 1. 크래시가 아니라
행업이며, 한 세션에서 `electron.exe` 290개 누적을 측정했다.

### 4.2 인과 사슬

**고리 1 — 트리거: 답할 수 없는 APP-012 모달. 두 가지 경로가 있다.**

- `code-chat-roundtrip.spec.ts` — 4개 테스트가 메시지를 전송해 run을 시작한 직후
  `afterEach`에서 `close()`를 부른다. close 시점에 run이 in-flight이라
  `confirmQuit`의 활동 질의가 `runs ≥ 1`을 보고한다. (누수 4×5 = **20**)
- `crash-recovery.spec.ts` — 3개 테스트가 크래시 스태시에 dirty 버퍼를 써 넣고
  close한다. explan/35에서 추가한 `unsavedFiles` 가드가 이를 읽어 "저장하지 않은
  편집 1건"을 감지한다. (누수 3×5 = **15**)

둘 다 앱은 **명세대로** 동작한다: APP-012 종료 확인 네이티브 모달
(`main.ts`의 `before-quit` → `confirmQuit`). 답할 주체가 없으니 우아한 종료는
끝나지 않는다. 두 번째 경로는 예측이 아니라 §3의 데이터가 알려줬다 —
crash-recovery의 실패는 35의 가드로 **새로 생긴 것**이다(가드는 옳다. 실제로
저장 안 된 편집이 있고, 묻는 것이 명세다).

*보강: 활동 질의는 1초 바운드(`ACTIVITY_REQUEST_TIMEOUT_MS = 1_000`), will-quit의
각 정리 단계도 유한(scheduler 5s / terminal 6s / agent 1.5s / stash 5s, 총 15s 캡)이라
종료를 무한정 붙잡을 수 있는 것은 모달뿐이다. run도 dirty 스태시도 만들지 않는
나머지 9개 스펙은 27회 전부 누수 0으로 닫혔다.*

**고리 2 — 하니스가 루트만 죽인다.** `close()`는 우아한 종료를 5초 기다린 뒤
`process.kill()`을 불렀다. Electron **루트 하나만** 죽고 renderer·GPU·agent
utility는 고아로 남는다.

**고리 3 — 뒤늦은 tree-kill은 실패한다.** 다음 줄의 `taskkill /PID <루트> /T /F`는
루트가 **이미 죽은** 뒤라 자식을 열거하지 못한다(Windows는 살아 있는 부모-자식
링크로 `/T`를 푼다). catch로 삼켜지고 고아는 남는다 — 실행당 40~45개 누수의 정체.

**고리 4 — 고아가 worker의 stdio 파이프를 쥔다.** Playwright는 Electron을
`stdio: ["ignore","pipe","pipe","pipe","pipe"]`로 spawn하고, 정리 완료 판정을
프로세스의 **`close` 이벤트**(exit *및* 모든 stdio 스트림 종료)에 건다:

```js
spawnedProcess.once("close", (exitCode, signal) => {
  processClosed = true;
  cleanup().then(fulfillCleanup);
});
```

Chromium 계열 자식은 부모의 stdio 핸들을 상속한다. 고아가 살아 있는 한 `close`는
발화하지 않는다.

**고리 5 — 결정적 고리: Playwright가 자기 kill을 건너뛴다.** worker teardown에서
`gracefullyClose()`가 `killProcess()`로 넘어가는데 그 구현은:

```js
if (spawnedProcess.pid && !spawnedProcess.killed && !processClosed) {
  // taskkill /pid <pid> /T /F
} else {
  // "<skipped force kill ...>"
}
await waitForCleanup;   // ← close 이벤트를 기다린다
```

하니스가 이미 `process.kill()`을 불러 `spawnedProcess.killed === true`이므로
Playwright는 **자기 tree-kill을 건너뛰고** 오지 않을 `close`를 기다린다. 60초 뒤
runner가 worker를 강제 종료하고 종료 코드가 1이 된다.

이 고리는 코드 읽기에 그치지 않고 실측했다:

```text
before kill: killed=false
after  kill: killed=true  -> Playwright의 (!killed) 가드는 FALSE (tree-kill을 건너뜀)
```

### 4.3 왜 이전 세 번의 시도가 실패했는가

| 시도 | 결과 | 이 분석에서의 해석 |
| --- | --- | --- |
| `delay()` 타이머 unref | 유지, 단독 효과 없음 | 타이머는 원인이 아니었다(파이프가 원인) |
| close 후 무조건 tree-kill | 누수 290→40~45, 타임아웃 그대로 | 고리 3: 루트가 이미 죽어 `/T`가 무력화된 뒤였다 |
| tree-kill을 close 대기 앞으로 이동 | 되돌림 | 우아한 종료 기회를 없애 다른 테스트를 깼다. 문제는 "언제"가 아니라 "**루트가 살아 있는 동안**"이었다 |

### 4.4 수정

`launch.ts` `close()`의 `process.kill()`(루트만)을 `killProcessTree()`(루트가
**살아 있는 동안** `taskkill /T /F`)로 교체. 트리가 한 번에 죽으므로 파이프가
닫히고 → `close`가 발화하고 → `processClosed = true`가 되어 Playwright의
`gracefullyClose`가 대기 없이 끝난다. win32가 아니면 `child.kill()` 폴백.
packaged 경로(CDP)도 같은 순서 결함이 있어 함께 교정했다.

### 4.5 검증 — 결정적 플립

| 대상 | 수정 전 | 수정 후 |
| --- | --- | --- |
| chat-roundtrip 단독 ×3 | 3/3 exit 1 · 128초 · 누수 20 | **3/3 exit 0 · 48초 · 누수 0** |
| crash-recovery 단독 ×3 | 3/3 exit 1 · 111초 · 누수 15 | **3/3 exit 0 · 38초 · 누수 0** |
| **전체 스위트** | 클린 종료 **0회** (항상 teardown 타임아웃) | **23회 중 teardown 타임아웃 0회**, 20회 exit 0 |

23회 = 1차 검증 3 + 크래시 사냥 1차 8 + 2차 8 + PID가드 검증 4. exit 0이 아닌
3회는 teardown이 아니라 §5의 별개 크래시다. 소요 시간도 5.5분 → 3.5분(§6 가드
적용 후 3.1분)으로 줄었다.

## 5. 잔여 worker 크래시 — 조사 (원인 미확정)

### 5.1 증상

```text
x  1 test\e2e\a11y.spec.ts:89:7 › the welcome screen has no axe violations (0ms)
Error: worker process exited unexpectedly (code=3221226505, signal=null)
1 failed / 60 passed (3.6m)
```

`3221226505` = `0xC0000409` = `STATUS_STACK_BUFFER_OVERRUN`.

### 5.2 수집한 증거

**증거 A — 발생률.** 디버거 없이 전체 스위트 **15회 중 3회(20%)**. procdump를
붙인 8회 중 0회.

**증거 B — Node의 fatal 핸들러가 돌지 않았다.** 사냥 1차 8회 전체를
`NODE_OPTIONS=--report-on-fatalerror --report-directory=...`로 무장했고 크래시가
난 회차를 포함해 **리포트 0건**. V8 OOM·Node CHECK·assert 계열이면 반드시
리포트가 남는다.

**증거 C — 메모리가 아니다.** worker의 working set 최대 **254MB**. 힙 한계와
무관하다.

**증거 D — WER에 기록되지 않았다(교차검증 완료).** 크래시 시각을 포함한 12시간
구간에 node.exe의 Application 이벤트 1000이 **없다**. 같은 로그에 6분 뒤 내가
일부러 낸 합성 크래시(node.exe라는 이름의 프로세스, `0x80131623`)는
**정상 기록되었다** — 즉 로깅 경로는 살아 있고, 실제 크래시가 그 경로를 우회했다.

**증거 E — 0xC0000409의 의미.** 이름과 달리 스택 버퍼 오버런 전용이 아니라
`__fastfail`(int 0x29)의 **일반 코드**다. Microsoft는 이것이 예외 디스패치를
거치지 않고 즉시 종료한다고 문서화한다. 증거 B·D와 정합한다 — 핸들러도 WER도
못 보는 것이 정상 동작이다.

**증거 F — 죽는 것은 앱이 아니라 하니스다.** 종료된 프로세스는 Playwright
**worker(node.exe)**다. 테스트 대상 Electron 앱은 별개 프로세스이고, worker
재시작 후 나머지 테스트가 전부 통과했다(1차 run8은 60/61, 검증 run3은 60/61).

**증거 G — 위치: 항상 테스트 *사이*. "스펙 첫 테스트" 가설은 반증됨.**

관측 3회의 위치:

| 관측 | 실패 테스트 | 스펙 내 위치 |
| --- | --- | --- |
| 1차 검증 run3 | `cowork-document.spec.ts:45` (#30) | 스펙의 **첫** 테스트 |
| 사냥1 run8 | `a11y.spec.ts:89` (#1) | 스펙의 **첫** 테스트 |
| PID가드 run1 | `cowork-document.spec.ts:55` (#31) | 스펙의 **두 번째** 테스트 |

처음 두 관측으로 "스펙 모듈 적재 국면"을 유력 가설로 세웠으나, 세 번째 관측이
**반증했다** — 바로 앞 `:45`가 2.4초에 정상 통과한 뒤 `:55`가 0ms로 죽었다.
모듈은 이미 적재된 상태였다.

셋 모두에 공통되는 것은 **0ms** 하나다. 즉 테스트 본문이 시작되기 전, 직전
테스트의 `afterEach`(= `launched.close()`)와 다음 테스트 시작 **사이**에서
worker가 죽는다. 스펙 경계와는 무관하다.

**증거 G-2 — `taskkill` 호출과도 무관하다.** PID가드(§6) 적용 후 `taskkill`은
우아하게 닫히지 않는 ~7회에서만 실행된다. PID가드 run1의 크래시 지점(#30→#31,
cowork-document)은 `taskkill`이 **실행되지 않는** 구간이다. 하니스의 동기적
프로세스 spawn(`execFileSync`)을 원인으로 보던 가설도 이로써 약해진다.

**증거 H — 상류 선례.** Node 22/Windows에서 동일 종료 코드의 조용한 크래시가
네이티브 모듈 적재 국면에서 보고되어 있고 **상류에서도 미해결**이다
(nodejs/help#5119).

### 5.3 procdump로 잡지 못한 이유 — 과대해석 금지

2차 사냥 8회에서 크래시가 재현되지 않아 덤프를 얻지 못했다. procdump가 크래시를
억제했다고 말하고 싶어지지만 **그렇게 말할 수 없다**: 발생률 20%라면 8회 연속
무사고 확률이 `0.8⁸ ≈ 17%`다. 통계적으로 구분되지 않는다.

관측된 사실만 적으면: procdump를 붙인 회차는 평균 281초(281±5)로 붙이지 않은
회차 240초(209~290)보다 **느리고 분산이 훨씬 작다**. 디버거 부착이 타이밍을
바꾸는 것은 맞지만, 그것이 원인이라는 증거는 없다.

캡처 체인 자체는 사전 검증했다 — HKCU WER LocalDumps는 이 머신에서 무효였고,
procdump 부착은 네이티브 fail-fast를 8MB 덤프로 잡는 것까지 확인한 뒤 사용했다.

### 5.4 확정 / 기각 / 미확정

**확정:**

- 앱 결함이 아니다. 죽는 것은 하니스 worker다 (증거 F).
- teardown 행업과 다른 문제다. §4 수정 후 19회에서 teardown 타임아웃은 0회인데
  이 크래시는 계속 났다.
- Node의 fatal 경로가 아니다 (증거 B).
- 메모리 고갈이 아니다 (증거 C).

**기각:**

- ~~GPU 드라이버/BSOD 이력의 영향~~ — **이전 판에서 내가 적은 추정을 철회한다.**
  죽는 프로세스(Playwright worker)는 GPU를 쓰지 않는다. 7월 BSOD 이력은 사실이나
  이 크래시와 연결할 근거가 없었다. 근거 없는 환경 탓하기였다.
- 내 `taskkill`이 worker를 죽였을 가능성(§6의 PID 재사용 결함 포함) — **실측**:
  `taskkill /T /F`의 희생자는 종료 코드 **1**로 끝난다. 관측된 `0xC0000409`와
  맞지 않는다.
- 자원 고갈/누적 — 1차 run8은 스위트의 **첫 테스트**에서 났다.

**반증된 내 가설 (기록으로 남긴다):** "스펙 모듈 적재 국면의 fail-fast". 관측
2회로 세웠고 3회차가 반증했다 (증거 G). 상류 선례(증거 H)가 모듈 적재 맥락이라
그쪽으로 끌렸는데, 표본 2에서 패턴을 읽은 것이 성급했다.

**미확정:** 테스트 사이 구간에서 무엇이 `__fastfail`을 내는지 **모른다.**
증거 E(fail-fast 계열)와 증거 G(항상 테스트 사이, 0ms)까지가 말할 수 있는
전부다. 덤프 없이는 더 좁힐 수 없다.

### 5.5 영향과 대응

- 발생률 ~20%/전체 스위트 실행(15회 중 3회). 발생 시 무작위 테스트 1건이 0ms로
  실패하고 worker가 재시작되어 나머지는 통과한다. 앱 산출물은 온전하다. worker가
  죽는 순간 진행 중이던 앱은 `close()`를 못 거쳐 프로세스 5개가 남는다.
- `playwright.config.ts`는 `retries: process.env.CI ? 1 : 0` — **CI에서는 자동
  재시도로 흡수된다.** 로컬에서 retries를 켜면 실제 플레이크까지 가려지므로
  켜지 않고 사실대로 기록한다.
- 다음 조사 단계(하지 않았음): 덤프 확보가 전제다. 디버거 부착이 타이밍을 바꾸는
  문제를 피하려면 커널 수준 캡처나 장시간 무인 반복이 필요하다.

## 6. 조사 중 발견한 별개 결함 — 죽은 PID에 `taskkill /T` (수정함)

§4.4 수정을 넣을 때 이전 코드의 마지막 줄을 그대로 두었다:

```ts
// Belt-and-braces ... Killing an already-dead tree is a no-op, so this is unconditional.
killProcessTree(process);
```

**이 주석은 틀렸다.** Windows에서 회수된 PID는 재사용될 수 있고, 그 PID에
`taskkill /T /F`를 걸면 **무관한 프로세스와 그 자식들**이 죽는다. 스위트는 테스트당
한 번꼴로 이 호출을 하므로(실행당 ~61회) 드문 재사용도 가정만은 아니다. 게다가
무의미하다 — 루트가 죽은 뒤에는 트리를 열거할 수 없다는 것이 §4.2의 발견 자체다.

루트가 살아 있을 때만 실행하도록 가드했다. (이 결함이 §5 크래시의 원인은
아니다 — 위 "기각" 참조.)

**검증 (전체 스위트 4회).** 누수 회귀 없음 — 클린 종료한 3회 모두 잔존 0.
(1회는 §5의 worker 크래시라 `close()` 자체가 실행되지 못했고, 앱 1개분 5가 남았다.
이는 가드와 무관하다.)

부수 효과로 **실행이 눈에 띄게 빨라졌다**. 무조건 호출은 이미 죽은 PID에도
`taskkill` 프로세스를 매번 새로 띄웠고, 그것이 테스트당 약 1초였다:

| 구성 | 전체 스위트 소요 (초) | 평균 |
| --- | --- | --- |
| 무조건 `taskkill` (사냥1) | 209·230·282·290·264·215·215·218 | 240초 |
| **가드 후** | **182·177·173·211** | **186초** |

실행당 ~55초(23%) 단축. 즉 이 호출은 위험하기만 한 것이 아니라 비싸기도 했다.

## 7. 이 문서 이전 판에 대한 정정

1. **"GPU 드라이버 환경 기여를 배제할 수 없다"를 철회한다.** §5.4 기각 참조.
   근거 없이 환경을 지목한 서술이었다.
2. **"개별 스펙 단독 실행은 exit 0"(explan/35)은 불완전한 관찰이었다.**
   `code-chat-roundtrip`과 `crash-recovery`는 단독으로도 3/3 exit 1이다.
   당시 그 두 스펙을 단독으로 돌려보지 않았다.

## 8. 관련 문서

- explan/35 §5 — 이 문제를 "해결하지 못했다"로 기록한 시점의 상태.
- explan/33 — 패키지드 E2E에서 같은 파이프 문제를 회피한 CDP 경로.
- `desktop/test/e2e/launch.ts` — §4.4·§6 수정 대상.
- nodejs/help#5119 — 동일 종료 코드의 상류 미해결 사례.
