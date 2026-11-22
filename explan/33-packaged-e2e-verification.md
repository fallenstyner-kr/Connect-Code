# 33. 패키지된 실행 파일 E2E 검증 (2026-08-06)

`desktop/test/e2e/launch.ts`에 `CONNECT_CODE_E2E_PACKAGED=1` 모드를 추가해, 기존 E2E
스위트를 소스 빌드(`out/`)가 아니라 **사용자가 실제로 받는 산출물**(`forge-out/`의
`CONNECTCode.exe`)에 대해 실행할 수 있게 했다.

## 1. 왜 필요했는가

`desktop/scripts/verify-packaged-launch.mjs`가 자기 헤더에서 이 공백을 이미 지적하고
있었다.

> every other suite runs from source, against `out/`, never against `forge-out/`.

그 스크립트는 공백의 **일부**만 닫는다 — 앱이 기동하고, 재시작이 사용자 데이터를
보존한다. **UI는 전혀 구동하지 않는다.** 따라서 "패키징 후에도 기능이 동작하는가"는
아무도 확인하지 않았다.

이 모드가 도달하는 실패 형태는 패키징 고유의 것들이다.

- dev 서버에서만 해석되는 asset
- external로 남아 `app.asar`에 없는 모듈 (AGENTS.md §8.3.2가 경고하는 그 실패 —
  창도 로그도 없이 프로세스만 뜬다)
- renderer가 필요로 하는 것을 막는 fuse

**셋 다 빌드는 깨끗하게 통과하고 소스 기반 스위트도 전부 통과한다.**

## 2. Playwright의 `electron.launch()`를 쓸 수 없다

패키지된 바이너리에 `electron.launch()`로 붙으면 **행업한다.** 원인은 fuse다.

Playwright는 main process에 Node inspector로 부착하는데, 배포 바이너리는
`EnableNodeCliInspectArguments = false`로 fuse가 잠겨 있어 `--inspect`가 무시된다.
부착이 영원히 완료되지 않는다.

**이 fuse는 정확히 제 일을 하고 있다.** 테스트를 위해 fuse를 푼 변형 바이너리를
만드는 것은 "배포되는 바이너리를 검증한다"는 목적 자체를 없앤다. 그래서 다른 통로를
쓴다.

### 채택한 통로: Chromium 원격 디버깅

`--remote-debugging-port`는 **Chromium 플래그이지 Node CLI inspect 인자가 아니다.**
따라서 위 fuse의 적용 대상이 아니다. 이 사실은 가정하지 않고 fuse가 적용된 실제
바이너리에 대해 확인했다 — `/json/version`이 응답하고 `page` 타깃이 존재한다.

```text
CONNECTCode.exe --remote-debugging-port=<free> --user-data-dir=<temp>
  → /json/version 폴링
  → chromium.connectOverCDP()
  → contexts()[0].pages()[0]
```

## 3. 대가: main process 핸들이 없다

`LaunchedApp.app`이 패키지 모드에서 `null`이 된다. CDP는 renderer에 붙는 것이지
main process에 붙는 것이 아니다.

`mainProcess(app, …)`를 쓰는 스펙은 `PACKAGED_MODE`로 건너뛴다. 전수 확인해 4곳을
찾았다.

| 스펙 | 처리 | 사유 |
| --- | --- | --- |
| `sec.spec.ts` | 파일 전체 skip | `BrowserWindow.webPreferences` 검사 |
| `crash-recovery.spec.ts` | 파일 전체 skip | 창 강제 종료·userData 경로 조회 |
| `perf-baseline.spec.ts` | 파일 전체 skip | platform 메타데이터 샘플링 |
| `a11y.spec.ts` | **그 테스트 하나만** skip | `setZoomFactor`가 main 호출. 나머지 a11y 검사는 패키지 모드에서도 유효하므로 유지 |

**`sec.spec.ts`가 빠진다고 패키지 보안이 미검증인 것은 아니다.**
`verify-electron-security.mjs`(8건)와 `verify-electron-fuses.mjs`(5건)가 같은 산출물을
정적으로 검사하며, 이번 실행에서 전부 통과했다.

## 4. 통과를 신뢰할 수 있는 근거

두 모드가 같은 초록 줄을 출력하므로, **어느 바이너리를 구동했는지 스펙 자체가
증명해야 한다.** `code-pane-tabs.spec.ts`의 첫 테스트가 그것이다.

```ts
const url = launched.window.url();
if (PACKAGED_MODE) { expect(url).toContain("app.asar"); expect(url).toContain("forge-out"); }
else               { expect(url).not.toContain("app.asar"); }
```

패키지 renderer는 `file:///…/forge-out/…/resources/app.asar/out/renderer/index.html`에서
로드된다. 소스 실행은 디스크의 `out/renderer`에서 로드된다.

### 반증 3종

| 조작 | 기대 | 결과 |
| --- | --- | --- |
| `CONNECT_CODE_FORGE_OUT_DIR`를 없는 경로로 | 조용한 통과가 아니라 **skip** | 7건 skip ✓ |
| **소스만** 라벨 변경 후 `out/`만 재빌드 | 소스 실행 **실패**, 패키지 실행 **통과** | 정확히 그대로 ✓ |
| `draggable={false}` 후 재빌드 | 드래그 테스트만 실패 | 1건 실패 ✓ |

두 번째가 결정적이다 — 두 모드가 **실제로 다른 산출물을 읽는다**는 것을 증명한다.
패키지 실행이 조용히 소스로 대체됐다면 소스 실행과 함께 실패했을 것이다.

## 5. 실행 결과

| 대상 | 결과 |
| --- | --- |
| `gui:doctor` | 통과 (런타임·아이콘·릴리스 asset) |
| `gui:exe` 재패키징 | 성공 (app.asar 32MB, exe 226MB) |
| `verify:security` | **8/8** |
| `verify:fuses` | **5/5** |
| `gui:verify:launch` | 통과 (기동·재시작 데이터 보존·asar attribution·ConPTY smoke) |
| E2E 소스 모드 | **61 통과** |
| E2E 패키지 모드 | **45 통과 / 16 skip / 0 실패** |

## 6. 이 검증이 주장하지 않는 것

- **clean VM이 아니다.** 선행 런타임 부재·설치·업데이트·제거는 여전히 미검증(WV-02).
- **서명되지 않았다.** `verify:signature`는 `application NotSigned`를 WV-01로 허용하지만
  installer 산출물이 없으면 실패한다. `gui:exe`만 실행했으므로 `make`가 필요하다.
  서명 자체는 인증서가 없어 이 환경에서 닫을 수 없다.
- main process 계약(창 보안 preferences, 크래시 복구)은 패키지 모드에서 검증되지 않는다.
  소스 모드와 정적 검사가 그 몫을 맡는다.
