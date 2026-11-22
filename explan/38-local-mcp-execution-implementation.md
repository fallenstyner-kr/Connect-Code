# 38 — MCP 로컬 실행 구현 (GUI_Plan 42 L0~L3, 2026-08-07)

## 1. 무엇이 바뀌었나

`GUI_Plan/42-local-mcp-execution-plan.md` 전 단계를 구현했다. 이전 상태에서는
MCP를 **로컬에서 쓸 수 없었다**:

- 기본 서버 2개가 `npx -y @playwright/mcp@latest` — 인터넷·npm 필요
- 관리형 카탈로그가 `connect-mcp-*`를 지목하지만 실체가 없어 기동 불가
- stdio 서버가 사용자 PC의 Node 설치에 의존

이제 앱에 내장된 사이드카가 **인터넷 없이, Node 설치 없이, 설치 산출물 안에서**
동작한다.

## 1.5 정정 — 이 문서의 최초 판이 틀렸다

최초 판은 "L-2 충족"의 근거로 Electron 안에서 사이드카가 기동한 로그를 실었다.
**그 검증은 무효였다.** 사용한 것은 `node_modules/electron/dist/electron.exe`,
즉 **퓨즈가 적용되지 않은 개발용 바이너리**였다.

패키지 산출물로 다시 측정하자 결과가 뒤집혔다:

```text
패키지 바이너리 + ELECTRON_RUN_AS_NODE=1 → GUI로 기동, Node 실행 안 됨
  (network service / GPU process 로그가 앱이 떴다는 증거)
개발용 바이너리 + 동일 조건            → RAN_AS_NODE v24.18.0
```

원인은 `desktop/forge.config.ts`의 `FuseV1Options.RunAsNode: false`다. 의도된
보안 통제이고 `verify:fuses`가 지키고 있다 — **퓨즈를 되돌리는 것은 선택지가
아니었다.** 즉 자식 프로세스 방식은 출하 앱에서 원리적으로 동작할 수 없었고,
그보다 나쁘게는 **MCP 호출마다 앱 사본이 하나씩 뜨는** 동작이 되었을 것이다.

교훈은 방법론 쪽이다: 개발용 바이너리로 한 검증은 패키지 동작의 증거가 아니다.
같은 이유로 `explan/33`이 패키지드 E2E를 별도로 만든 것이었는데, 이번에 그 교훈을
적용하지 않았다.

수정은 §2.6.

## 2. 아키텍처

### 2.1 호스트 등록이 아니라 자기 감지 (AD-1)

`src/engine/mcp/`는 CLI·VSIX·desktop이 공유한다. 각 호스트가 런타임을 주입하는
설계는 세 곳에 배선이 필요하고, 빠뜨리면 **첫 도구 호출에서야** 드러난다.

대신 `McpSidecarRuntime.hostRequiresNodeSwitch()`가
`process.versions.electron`으로 판단한다. Electron이면
`ELECTRON_RUN_AS_NODE=1`을 launcher env에 실어 보내고, Node면 그대로 쓴다.
배선이 없으므로 빠뜨릴 수 없다.

**이 전제는 구현 전에 실측했다** (GUI_Plan 42 §4):

```text
[1] ELECTRON_RUN_AS_NODE=1 electron.exe -e "..."      → node v24.18.0
[2] 부모 env로 전달                                     → FAIL (initialize 타임아웃)
    허용목록이 변수를 걸러 Electron이 GUI로 기동
[3] launcher.env 경로                                   → PASS
```

[2]가 중요하다. **우회로가 없음**을 확인했다 — `MCP_CHILD_ENV_ALLOWLIST`에
`ELECTRON_RUN_AS_NODE`를 넣는 것은 답이 아니다. 그러면 부모에서 상속되어
호스트 자신이 평범한 Node로 시작할 수 있다. 반드시 launch마다 명시해야 한다.
그래서 `McpStdioTransport`에 `envOverlay` 인자를 추가했고, 허용목록 **뒤에**
적용된다.

### 2.2 리소스 경로 — 명시 override는 절대적 (구현 중 발견)

`resolveMcpResourceRoot()`는 override → `process.resourcesPath/mcp` →
`__dirname` 상향 탐색 순서다.

첫 구현은 override를 "첫 번째 후보"로 취급해, 존재하지 않으면 계속 탐색했다.
**테스트가 이것을 결함으로 드러냈다**: 호스트가 특정 디렉터리를 지목했는데
resolver가 다른 곳에서 찾은 사이드카를 실행할 수 있다. "지목받고, 다른 곳을 보고,
찾은 것을 실행한다"는 폴백이 아니라 지시를 무력화하는 것이다. 명시 override는
존재하지 않으면 **not found**를 반환하도록 고쳤고, 회귀 테스트로 고정했다.

경로 이탈도 막는다 — `resolveSidecarEntry`는 resolve 후 루트 접두사를 확인한다.

### 2.3 Preflight — 프로세스가 생기기 전에 판정 (L0-4)

`McpPreflight.preflightMcpServer()`가 10개 상태를 반환한다:
`ready` / `disabled` / `not-managed` / `unknown-catalog-entry` /
`missing-sidecar` / `hash-mismatch` / `runtime-unavailable` /
`forbidden-launcher` / `untrusted-workspace` / `requires-external-service`.

설계상 중요한 점 셋:

- **custom 서버에는 판정하지 않는다**(`not-managed`). 앱은 사용자가 설정한
  서버의 provenance에 대해 아무 주장도 할 수 없다. 초록 체크를 붙이는 것이
  거짓말이 된다.
- **`workspaceTrusted`는 `false`일 때만 막는다.** `undefined`(신뢰 개념이 없는
  CLI)를 `false`처럼 다루면 CLI에서 관리형 서버를 영영 못 쓴다.
- **사유 문자열에 절대 경로를 넣지 않는다.** 이 텍스트는 렌더러와 지원 번들에
  도달하고, "sidecar not found at C:\Users\<이름>\..."은 계정명을 노출하면서
  진단 가치는 상태 코드가 이미 제공한다.

### 2.4 오프라인 가드 (L0-3)

`GUI_Plan/38` §6.2가 "production 실행 경로에 npx/npm/uvx/pip/git이 있으면 실패
처리"를 규정했으나 **집행 코드가 없었다**. `isForbiddenManagedLauncher()`로
집행한다. 디렉터리와 `.cmd`/`.exe` 접미사를 벗겨 basename으로 판정하므로
`C:\...\npx.cmd`도 걸린다. **custom 서버에는 적용하지 않는다** — 기존 구성을
전부 깨뜨리고, 어차피 앱이 보장하지 않는 영역이다.

### 2.5 무결성 — 강한 순서대로 (L1)

`sidecar.sha256`(카탈로그, `app.asar` 안) → manifest(`resources/mcp/manifest.json`,
사이드카 옆) 순으로 확인한다. 둘은 등가가 아니다:

- 카탈로그 pin은 리소스 디렉터리를 편집해도 닿지 않는다
- manifest는 손상·부분 설치는 잡지만 의도적 치환은 못 잡는다
- **둘 다 installer 서명(WV-01)의 대체재가 아니다.** 서명이 없는 상태에서
  가용한 것이고, 등가로 취급하지 않고 그 순서로 확인한다

불일치는 경고가 아니라 **거부**다.

### 2.6 수정 — 인프로세스 실행 경로 (AD-5)

퓨즈를 되돌릴 수 없고, 패키지된 Windows 설치본에는 빌려 쓸 다른 Node 런타임도
없다. 그래서 1차 개발 사이드카는 **호스트 프로세스 안에서** 돈다.

- `McpInProcessTransport` — `McpTransport`를 구현하는 인메모리 전송. 요청 타임아웃,
  취소 시 진짜 JSON-RPC id로 `notifications/cancelled`, 서버→클라이언트 요청 응답까지
  stdio 전송과 같은 계약을 지킨다.
- 사이드카는 `handleFilesystemServerMessage` / `setFilesystemServerEmit` /
  `resetFilesystemServerState`를 노출하도록 분리했다. stdio 진입점은
  `require.main === module`일 때만 붙는다 — 인프로세스로 import했을 때 호스트의
  stdin을 가로채면 안 되기 때문이다.
- `canHostNodeChild()`가 경로를 고른다. **바이너리에 물어본다** — Electron인지
  추론하는 것으로는 부족하다(개발용은 되고 패키지는 안 된다). `-e "process.exit(42)"`를
  실행해 42가 나오는지 본다. 결과는 캐시한다.
- 자식 프로세스 경로는 **버리지 않았다.** 실제 Node에서 도는 CLI에서는 그쪽이
  유효하고, 3rd-party 사이드카는 프로세스 경계가 필요하다.

포기한 것은 프로세스 경계다. 그 경계가 막고 있던 것은 **우리 자신의** read-only·
경로 검증된 코드이고, 그것은 3rd-party 서버에 대한 위협과 같지 않다. 3rd-party
사이드카에는 여전히 진짜 프로세스가 필요하며 그것은 `utilityProcess` 기반 메인
프로세스 브로커를 요구한다 — **최초 판이 "upstream 추가는 manifest 항목 하나"라고
쓴 것은 이제 틀렸다.** 선행 조건이 하나 더 있다.

구현 중 `canHostNodeChild()`에서 버그를 하나 더 잡았다. 조기 반환이 프로브 시임보다
앞서 있어, 퓨즈 분기를 시험하려던 테스트가 조용히 자식 프로세스 경로를 타고
**엉뚱한 이유로 통과**하고 있었다. 기록된 답이 모든 추론보다 우선하도록 고쳤다.

## 3. 번들 사이드카 — 왜 upstream이 아니라 1차 개발인가 (AD-3)

계획 원안은 upstream `modelcontextprotocol/servers/src/filesystem`을 exact tag로
번들하는 것이었다. 바꾼 이유:

`GUI_Plan/38` §2.3은 내장 Filesystem MCP를 **read-only**로 규정한다(쓰기는
diff·체크포인트·승인 경계를 가진 native file tool 소관). upstream은 write/move/
delete 도구를 포함하므로, 번들하면 **도구를 싣고 나서 끄는** 형태가 된다. 그러면
경계가 설정에 살고 편집 한 번으로 사라진다.

1차 개발 사이드카는 **write 도구가 아예 존재하지 않는다.** 경계가 구조적이다.
테스트가 이것을 직접 확인한다 — 도구 이름에 write/delete/move/create/edit/rename가
없어야 한다.

패키징 경로(manifest·해시·리소스 레이아웃·해석기)는 원안 그대로다. 다만 upstream
추가가 "manifest 항목 하나"라고 쓴 최초 판은 §2.6에서 정정했다 — 3rd-party
사이드카는 인프로세스로 돌릴 수 없으므로 `utilityProcess` 기반 프로세스 브로커가
선행되어야 한다.

### 3.1 경로 경계

`realpath`로 해석한 뒤 루트 안인지 확인한다. `resolve`가 아니라 `realpath`인
이유: 워크스페이스 안의 심볼릭 링크가 `C:\Users\<이름>\.ssh`를 가리키면
**어휘적으로는** 루트 안이지만 실제로 읽는 파일은 밖이다. `GUI_Plan/38` §3이
ImageSorcery의 경로 옵션에 대해 기록한 것과 같은 부류다. 테스트가 실제 심볼릭
링크로 확인한다(Windows에서 링크 생성 권한이 없으면 건너뛴다 — 없는 커버리지를
있는 것처럼 보이지 않게).

roots는 명령줄 플래그가 아니라 MCP `roots/list` 요청으로 받는다. 워크스페이스
전환이 프로세스 재시작 없이 반영된다.

## 4. 상태 표면 (L2)

`McpManager.status()`가 관리형 서버에 preflight를 적용한다. 이전에는 사이드카가
없어도 **`configured`**를 보고했다 — 설정이 완전한지만 물었고, 카탈로그가
채워주므로 항상 완전했다. 사용자는 준비된 서버를 보고, 실패는 첫 도구 호출의
타임아웃으로 도착했다.

`unavailable` 상태를 추가하고 `preflight` 코드를 함께 실었다. custom 서버는
`configured` 그대로 — 설정이 완전하다는 것은 사실이고, 명령이 존재하는지는
사용자 소관이다.

## 5. Zone 게이트 (L3) — 배선하지 않고 가드로 고정

`explan/37` §4가 확인한 대로 `evaluateCrossZoneTransfer`·`deidentifyQuery`는
호출자가 0이다. 지금 배선하면 **검증할 대상이 없는 코드**를 늘리게 된다 —
로컬에서 실행 가능한 카탈로그 항목이 전부 `confidential-local`이기 때문이다.

그래서 계획 §7의 선택 B를 택하고, 상태를 **실행 가능한 규칙**으로 고정했다
(`test/mcp-zone-wiring.test.ts`):

> 게이트는 "로컬에서 실행 가능한 internet-zone 항목이 없는 동안에만" 미배선으로
> 남을 수 있다.

`internet-isolated` 항목에 sidecar가 붙는 순간 테스트가 실패하고 무엇을 먼저
만들어야 하는지 이름을 댄다. **반증했다** — playwright 항목에 sidecar를 임시로
붙이자 3건이 실패했고, 되돌리자 4/4 통과했다.

이 기법은 `settings-registry-wiring.test.ts`가 설정 배선 누락을 잡는 방식과 같다.

## 6. 검증

| 항목 | 결과 |
| --- | --- |
| 신규 테스트 `mcp-local-sidecar` | **24/24** (실 사이드카 e2e·인프로세스·브리지 가드 포함) |
| 신규 테스트 `mcp-zone-wiring` | **4/4** (반증 확인) |
| MCP 전체 (기존 108 + 신규 28) | **136/136** |
| root 전체 스위트 | **1442/1442** |
| desktop unit / component / contract / security | **607 / 109 / 20 / 5** 전부 통과 |
| typecheck root·cowork·desktop | 통과 |
| 사이드카 manifest 검사 | 통과 |

**패키지 산출물 검증 (14/14)** — 실제로 빌드한 `forge-out` 산출물 대상:

```text
Part A — 출하 바이너리 자체
  PASS 패키지 사이드카 존재, 다이제스트가 패키지 manifest와 일치
  PASS 출하 바이너리가 Node 인터프리터가 되기를 거부 (RunAsNode 퓨즈 활성)

Part B — 그 조건에서의 실제 MCP 콜 (브리지 경로)
  PASS 리소스 루트가 패키지 쪽으로 해석됨
  PASS preflight ready — 인프로세스 경로 선택
  PASS MCP CALL read_text_file / list_directory / get_file_info /
       list_allowed_directories 전부 실제 값 반환
  PASS 워크스페이스 밖 경로 거부
  PASS write_file은 MCP_OPERATION_DENIED로 정책 거부
```

두 부분으로 나뉜 이유가 곧 발견 내용이다: 퓨즈된 바이너리는 프로브 스크립트
자체를 실행할 수 없다. Part A가 그 거부를 측정하고, Part B가 그 측정값을 고정한
채 전 구간을 돌린다.

### 6.1 §2 완료 기준 대조

| 기준 | 상태 | 근거 |
| --- | --- | --- |
| L-1 인터넷 없이 | **충족** | 사이드카는 로컬 파일, 네트워크 호출 없음. 오프라인 가드가 package runner 사용을 거부 |
| L-2 별도 런타임 없이 | **충족** | 패키지 앱은 Node 자식을 띄울 수 없고(퓨즈 측정), 인프로세스로 동작 |
| L-3 설치 산출물에 포함 | **충족** | `package:dir` 실행 → `forge-out`에 사이드카·manifest 존재, 다이제스트 일치 |
| L-4 못 쓸 때 이유를 말한다 | **충족** | preflight 10개 상태, `McpManager.status()`가 `unavailable`+코드 노출 |

## 7. 하지 않은 것

- **에이전트를 통한 MCP 콜은 시도했으나 완료하지 못했다.**
  `desktop/test/e2e/mcp-agent-call.spec.ts`에 하니스를 만들었다 — 루프백 포트에
  OpenAI 호환 스텁을 띄우고, 프로필·`integrations.mcp.*`·권한 모드를 시드해
  패키지 앱을 구동한다. 앱은 스텁까지 **도달한다**(프로바이더 표시가
  "Stub / stub-model"로 바뀌고 런이 시작된다). 그러나 런이 `RUNTIME_FAILED`로
  끝난다.

  이분 탐색 결과 **MCP 경로 문제가 아니다**: 스텁이 도구 호출 없이 텍스트만
  반환해도 동일하게 실패한다. OpenAI 실제 청크 형태
  (`id`/`object`/`created`/`model`/`index`/`finish_reason`)로 맞춰도 그대로였고,
  렌더러가 "연결 끊김"을 함께 표시하므로 파서 거부가 아니라 **에이전트 프로세스가
  끊기는** 쪽으로 보인다. 원인을 특정하지 못했다.

  스펙은 삭제하지 않고 사유를 적어 `test.skip`으로 두었다 — 게이트를 빨갛게
  두지 않으면서 작업을 보존하기 위해서다. 다음 단계는 같은 스텁으로 MCP가 아닌
  최소 도구 호출을 시켜 보는 것이다: 그것도 실패하면 스텁 계약이 틀린 것이고,
  통과하면 MCP 도구 등록 쪽이다.

  이것으로 증명되지 않은 것은 **"실행 중인 에이전트가 브리지 도구를 등록하고
  모델의 tool call을 그리로 라우팅한다"** 한 가지다. 브리지 도구가 패키지된
  사이드카를 상대로 실제 동작하는 것(분류 정책·경로 경계 포함)은 §6에서
  증명되어 있다.
- **Part A와 Part B가 한 프로세스 안에서 동시에 돌지는 않았다.** 퓨즈된 바이너리가
  프로브를 실행할 수 없기 때문이며, 그 사실 자체가 Part A의 결과다.
- **기본 설정의 npx 항목을 바꾸지 않았다.** `GUI_Plan/38` §4.2대로 기존 사용자
  설정을 강제 변경하지 않는다. 승격 제안은 후속 작업이다.
- **Playwright/Office/ImageSorcery/VM은 범위 밖**이다(GUI_Plan 42 §8).
- **HTTP 트랜스포트 실서버 구동**은 여전히 미검증이다(`explan/37` §6과 동일).

## 8. 변경 파일

**신규**

- `src/engine/mcp/McpSidecarRuntime.ts` — 런타임 감지·리소스 경로·manifest
- `src/engine/mcp/McpPreflight.ts` — preflight 10상태·오프라인 가드
- `src/sidecars/filesystem/server.ts` — read-only 파일시스템 MCP 서버
- `scripts/prepare-builtin-mcp.mjs` — esbuild 번들·SHA-256 manifest·`--check`
- `test/mcp-local-sidecar.test.ts`, `test/mcp-zone-wiring.test.ts`

**수정**

- `BuiltinMcpCatalog.ts` — `BuiltinMcpSidecar` 서술자, filesystem 항목에 연결
- `McpStdioTransport.ts` — `envOverlay` 인자(허용목록 뒤 적용)
- `McpLifecycle.ts` — 관리형 분기·`McpPreflightFailure`·상태에 preflight 기록·`workspaceTrusted`
- `McpManager.ts` — `unavailable` 상태와 preflight 코드
- `src/types/node-shim.d.ts` — `readFileSync(path): Buffer` 오버로드(다이제스트용)
- `desktop/forge.config.ts` — `extraResource`로 `resources/mcp`
- `package.json` / `desktop/package.json` — `mcp:prepare`·`mcp:verify`·pretest·패키징 순서
- `.gitignore` — 빌드 산출물 `resources/mcp/`

## 9. 관련 문서

- `GUI_Plan/42-local-mcp-execution-plan.md` — 대상 계획.
- `explan/37-mcp-feature-verification.md` — 착수 전 사실 확인.
- `GUI_Plan/38-built-in-mcp-server-suite-plan.md` — 상위 설계, §6.2 오프라인 규칙.
- `explan/30-mcp-protocol-zones-router-delegation.md` — §5에서 다룬 zone 서술.
