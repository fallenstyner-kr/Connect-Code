# 39. 도달성 게이트와 Cowork UI 배선 (2026-08-08)

`GUI_Replace/23` 재감사의 후속 실행. 이 문서는 **새로 생기거나 의미가 바뀐 함수·클래스**를 기록한다.
결정 배경은 `GUI_Replace/24`, 요약은 `code-map.md` 최상단에 있다.

---

## 1. `desktop/test/contract/ipc-reachability-contract.test.ts` (신규)

**IPC의 다섯 번째 계층 — "부를 수 있다"가 아니라 "실제로 부른다".**

| 요소 | 설명 |
| --- | --- |
| `NOT_CALLED_BY_RENDERER: Record<string, string>` | 렌더러가 부르지 않아도 되는 브리지 함수와 **그 사유**. 허용되는 사유는 두 가지뿐 — (a) 같은 일을 하는 다른 경로가 이미 있다, (b) main이 그 동작을 소유한다. "나중에 UI 만든다"는 사유가 아니다 |
| `bridgeBindings(): Promise<Binding[]>` | `preload.ts`를 줄 단위로 훑어 `group: {` 블록 안의 `api: (…) => invoke(IpcMethods.X, …)` 바인딩을 수집 |
| `rendererSource(): Promise<string>` | `desktop/src/renderer` 전체(`.ts`/`.tsx`, `.d.ts` 제외)를 하나로 연결 |
| `isReached(source, binding)` | `\.<group>\s*\.\s*<api>\b` — **그룹으로 한정**하고 **호출 괄호를 요구하지 않는다** |

`isReached`의 두 선택에는 각각 실측 근거가 있다.

- **그룹 한정**: 이름만 보면 `workspace.close`가 아무 `panel.close()`에나 걸린다.
- **괄호 없음**: `FileTree.tsx:69-70`이 `code.moveEntry`/`copyEntry`를 **함수 값**으로 집어 나중에
  호출한다. `\.name(`을 요구한 최초 계측은 이 둘을 미도달로 오판했고, 그 오판이 재감사 §5의
  숫자에 그대로 들어갔다.

테스트 5개 중 2개는 **게이트 자체가 공허해지는 것**을 막는다(바인딩 100종 미만, 렌더러 소스
100KB 미만이면 실패). 나머지 1개는 면제가 참이 아니게 되면(= 이제 호출되면) 실패한다.

## 2. `scripts/verify-doc-citations.mjs` (신규)

문서의 `파일.ts:줄` 인용이 **파일 끝을 넘어가는지** 검사한다. 오펀 게이트와 같은 baseline 방식.

| 요소 | 설명 |
| --- | --- |
| `byBase: Map<string, string[]>` | basename → 저장소 내 모든 경로. `Foo.ts` 인용이 `Foo.tsx`로도 해석된다(문서 표기 관행) |
| baseline 키 | **`<문서> → <파일>:<줄>`. 문서 자신의 줄 번호는 넣지 않는다** |
| `--list` | 문서 줄 번호까지 포함한 사람용 목록 |
| `--write-baseline` | 리팩터로 인용 대상이 정당하게 이동했을 때 갱신 |

**baseline 키에서 문서 줄 번호를 뺀 것은 실측 결과다.** 처음에는 `<문서>:<줄> → <파일>:<줄>`로
저장했는데, 문서에 문단 하나만 넣어도 아래 인용이 전부 밀려 30건 전체가 "신규"로 잡혔다.
게이트의 주장은 "이 문서가 없는 줄을 가리킨다"이며, 그 주장은 문서 어디에 쓰였는지와 무관하다.

`.claude/worktrees/`는 스캔에서 제외한다 — 저장소 전체 사본이라 인용을 그쪽 파일에 대고
해석하면 실제 파일이 아니라 사본의 줄 수를 보게 된다.

## 3. `desktop/scripts/verify-e2e-build.mjs` (신규)

E2E 전 spec이 `test.skip(!isBuilt(), …)`으로 시작하므로 **빌드가 없으면 62건 전부 스킵하고
exit 0**이 된다. 아무것도 검증하지 않은 초록이다. 이 사전검사는 dev(`out/main/main.js`) /
packaged(`forge-out/.../ConnectCode.exe`) 산출물이 없으면 **exit 1**로 끝낸다.
spec 각각의 스킵은 그대로 둔다 — 부분 체크아웃을 쓰는 사람을 위한 것이다.

## 4. `desktop/src/renderer/tabs/cowork/CoworkContext.tsx` (추가)

| 추가 | 동작 |
| --- | --- |
| `setProjectArchived(projectId, archived)` | `cowork.archiveProject`/`restoreProject` 호출. **열려 있는 프로젝트를 보관하면 닫는다** — `projectGeneration` 증가 → 지속 projectId 삭제 → 뷰 상태 초기화 → 목록 재조회 |
| `exportJobs: CoworkExportJobView[]` | 진행 중 내보내기. `exportArtifact` 성공 시 추가, **잡의 종료 이벤트로만 제거**(취소 요청 시점이 아니라) |
| `cancelJob(jobId)` | `cowork.cancelJob`. 목록에서 지우지 않는다 — 실제로 멈췄다는 신호는 이벤트다 |
| `listConnectedFolder(rootId, relPath?)` / `readConnectedFile(rootId, relPath)` | 읽기 전용 통과. **`error` 상태를 건드리지 않는다** — 곁 패널의 실패가 본 흐름의 메시지를 덮어쓰면 안 된다 |

`setProjectArchived`는 `deleteProject`의 정리 블록을 **공유하지 않고 복제**했다. 삭제 경로는 이
파일에서 유일하게 되돌릴 수 없는 동작이고, 두 번째 호출자를 위해 그것을 리팩터하는 것은
동작하는 파괴적 경로를 위험에 빠뜨리는 일이다.

## 5. `desktop/src/renderer/tabs/cowork/ConnectedFolderBrowser.tsx` (신규)

부여된 연결 폴더의 읽기 전용 탐색기. 모든 경로는 grant 루트 기준 상대 경로이며,
렌더러는 절대 경로를 알지도 만들지도 못한다(P1-1). `PREVIEW_LIMIT = 20_000`자로 미리보기를 자른다.
디렉터리 진입 실패 시 **이전 목록을 유지**한다 — 한 번의 실패가 읽고 있던 패널을 비우면 안 된다.

## 6. `desktop/src/agent/CoworkRunService.ts` · `agentRunShared.ts` (백엔드 결함 수정)

`CoworkJob`에 **선택적** `cancel?: () => void`를 추가했다.

문서 AI·이미지 잡은 런타임 run이므로 `abort` 중단으로 멈춘다. **내보내기는 아니다** —
`CoworkExportService`가 잡마다 자기 `AbortController`를 갖고, 렌더/쓰기 단계는 그 신호만 본다.
기존 `cancelCoworkJob`은 등록 시점에 만든 **다른** 컨트롤러를 중단시켜 `status = "cancel-requested"`만
찍고 실제로는 계속 쓰고 있었다. 취소를 보고하면서 아무것도 취소하지 않는 버튼이 될 뻔했다.

- 등록: `cancel: () => orchestrator.exportService.cancel(jobId)`
- 취소: `job.cancel?.()`를 `abort`/`bridge.cancel`과 함께 호출

옵셔널 필드이므로 기존 `CoworkJob` 생성 지점은 하나도 바뀌지 않는다.

## 7. `desktop/test/e2e/mcp-agent-call.spec.ts` (스킵 해제)

두 결함 모두 **테스트에 있었고 제품에는 없었다**.

1. `stubPort`가 `0`인 채 프로필에 `http://127.0.0.1:0/v1`이 들어갔다. `reservePort()`는 정의만
   되고 호출된 적이 없다. 지금은 `stub.listen(0)` 후 **리스닝 소켓에서 포트를 되읽는다** —
   예약 후 재바인딩보다 경합이 없다.
2. 포트를 고치자 에이전트가 브리지 도구를 등록하고 모델 tool call을 라우팅했으며, 사이드카가
   `"The path is outside the workspace root."`로 거부했다. 도구 호출이 tmpdir 스크래치 파일을
   가리키고 있었다 — **경로 경계가 정상 작동한 것**이다. 이제 `launched.workspaceRoot` 안의
   사본을 가리킨다.

## 8-a. 미구현 기능 정리 (2026-08-08 후속)

### `IntegrationsSettingsPanel.tsx` — 스텁 제거

| 변경 | 내용 |
| --- | --- |
| 데이터 출처 | `settings.getIntegrations()`(하드코딩 `[]`) → `cowork.listIntegrations({ workspaceId })` |
| 새 상태 | `inventory: IntegrationInventory \| null` (기존 `integrations: IntegrationSummary[]` 제거) |
| 작업 폴더 없음 | 빈 목록 대신 **왜 비어 있는지** 표시. 인벤토리는 workspace 범위(스킬 경로·trust)라 workspace 없이 물어볼 것이 없다 |
| 실패 처리 | `.catch(() => null)` — **인벤토리 실패가 MCP 편집기를 내리지 않는다.** 편집기가 곧 고장난 커넥터를 고치는 수단이다 |

제거한 IPC 표면: `IpcMethods.SettingsGetIntegrations`, `settingsRoutes`의 핸들러,
`preload.getIntegrations`, `desktopApi.IntegrationSummary`, 계약 테스트의 `MAIN_OWNED` 항목.
**전달(forward)이 아니라 제거를 택한 이유**: 하나의 인벤토리에 두 개의 경로가 있었던 것이
두 화면이 다른 답을 하게 된 원인이기 때문이다.

### `telegramHandler` — `/telegram test <chatId> <message>`

`runTelegramTextMessage`의 **유일한 호출자**. 설정 검증 → 채팅ID 허용 → 프로필 해석 →
공용 런타임 실행까지 실제 수신 메시지와 같은 경로를 타되 **전송 계층만 없다.**

- `context.session.workspaceRoot`에서 작업 폴더를 얻는다(슬래시 컨텍스트에 workspaceRoot 필드는 없다)
- `context.secrets`는 선택 필드라 없으면 거부한다
- 브리지는 prompter 없이 런타임을 만들므로 `AutoPermissionPrompter(false)` — **모든 권한 요청이 거부된다.**
  원격 발신자가 구동하는 경로에 맞는 자세다
- 출력의 status 줄은 `/telegram status`와 같은 문자열이라 **토큰이 들어가지 않는다**

없는 것은 롱폴링/`sendMessage` 전송 데몬이다. 상시 네트워크 서비스 + 토큰 수명주기는
별도 제품 결정이므로 이번 범위에서 제외했다.

### 삭제

`src/cowork/business/CapabilityGate.ts` — 모든 export에 살아 있는 동등물이 있었다:
`checkCapability`/`requirementsForAction` → `ImageGenerationProvider`(`IMAGE_CAPABILITY_NOT_SUPPORTED`),
`routeRunPurpose` → `ToolVisibilityPolicy`/`specs`, 시스템 프롬프트 → `promptTemplates`.
배선하면 게이트가 두 개가 되므로 삭제가 맞다. 배럴(`business/index.ts`)의 재수출도 함께 제거.

## 8. `scripts/verify-production-imports.mjs` (계측 결함 수정)

`ENTRYPOINTS`에 `desktop/src/renderer/main.tsx`와 `desktop/src/preload/preload.ts`를 추가하고
`resolveSpecifier`에 `.tsx` 후보를 넣었다.

두 진입점이 없는 동안 **렌더러만 import하는 `src/` 모듈이 오펀으로 보고**됐고,
`errors/ApplicationError.ts`와 `contracts/events.ts`가 그 상태로 `orphan-baseline.json`에 앉아
있었다. 재감사가 "계층 전체가 죽었다"고 판단한 직접적 원인이다.
**허위 오펀은 누락된 오펀보다 위험하다 — 삭제를 유도한다.**
