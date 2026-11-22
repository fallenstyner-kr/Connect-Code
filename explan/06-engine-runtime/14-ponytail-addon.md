# Ponytail 애드온 호환과 실행 화면

상위 계약: [Plan 174](../../Plan/174-ponytail-addon-compatibility-and-ui.md). 실행 및 발견 로그: [QA 로그](../../Debug/ponytail-addon-20261026/work-log.md).

## 자산과 라이선스

`scripts/vendor-ponytail.mjs`는 Ponytail 5.3.2의 커밋 `09c434ab73ca43761c5d8b0c5d341926c2fba710`에서 SKILL.md 6개·Codex 매니페스트·LICENSE만 내려받는다. `resources/ponytail/upstream.json`에 파일 SHA-256을 남기고 `src/skills/PonytailAssets.generated.ts`에 텍스트와 MIT 고지를 넣는다. 런타임 다운로드와 원본 JS/셸 훅 실행은 없다. 갱신은 개발자가 스크립트의 커밋을 변경하고 검증한 뒤 명시 실행한다.

## 함수와 경계

- `SkillLoader.parseFrontmatter`: `description: >`, `>-`, `>+`의 줄 접기와 문단, 기존 `|` 리터럴 및 인라인 값을 처리한다. 본문 16 KiB 제한은 유지한다.
- `ManifestParser.parsePluginManifest/File`: id가 없는 `name: ponytail` 형식만 instructionAddon으로 변환한다. 원본 tools/adapter는 거부하고 hooks/modules는 실행하지 않는다. 루트 간이 매니페스트의 버전은 `.codex-plugin/plugin.json`에서 읽는다. 내부 경로 메타데이터는 파일 위치에서 계산하며 일반 매니페스트가 위조할 수 없다.
- `RuntimeSkillCatalog.loadRuntimeSkillCatalog`: 기존 설정/Claude/생성 스킬에 모드 활성 시 내장 스킬, 명시적으로 켠 plugin 경로의 Ponytail 스킬을 병합한다. 같은 이름의 외부 스킬이 있으면 내장 복사본을 추가하지 않는다. ID 해석과 모델 색인은 같은 목록을 공유한다.
- `PonytailAddon.effectivePonytailMode`: 세션 override → 저장된 기본 모드 → off. 잘못된 저장값은 off. `ponytailInstructions`는 모드별 지침 또는 일회성 review/audit/debt 지침을 반환한다.
- `PonytailAddon.isPonytailCodingRun`: Cowork 문서/이미지/혼합 생성·Cowork 표면·ambiguity gate를 코딩 지침에서 제외한다. 자동 주입과 일회성 지침, 실행용 설정/하위 작업자 전달, 실제 표시 모드가 같은 판정을 쓴다. Code→Cowork→Code에서도 선택 모드는 유지하고 지침은 중복하지 않는다.
- `ConversationRuntime`: 기존 applied-skill transient system 마커로 주입하고 저장·원장 기록에서 제외한다. 다음 실행에서 이전 주입을 제거하므로 OFF·일회성 실행 후 재실행에 이전 지침이 남지 않는다. 훅 전체를 꺼도 명시적 Ponytail 모드는 적용된다.
- `PonytailCommands.registerPonytailCommands`: 여섯 공유 명령. 모드 저장은 복사본을 먼저 저장하고 성공한 뒤 live 객체에 반영한다. `reset`은 override를 지운다. review/audit/debt는 원래 명령을 유지한 run을 만들고 help/gain은 모델 없이 텍스트를 반환한다. gain은 외부 벤치임을 명시한다.
- `createRuntimeEnvironment`/`SubagentRunner`/`CliSettings`: 실행별 세션 모드를 settings 스냅숏에 담아 작업자로 전달한다. 일반 `CONNECT_CODE_PONYTAIL_MODE`는 설정 파일을 존중하고, 부모의 `CONNECT_CODE_PONYTAIL_PARENT_MODE`는 해당 실행에서 우선한다. 부모 OFF도 명시하여 오래된 shell 값이 재활성화하지 못한다.
- `DesktopAgentRuntime.runCommand`: 모드 명령을 공유 레지스트리로 처리하고 해당 작업공간 실행 중에는 변경을 거부한다. 기존 세션 변경 잠금으로 저장을 직렬화한다. 설정 UI는 생성 레지스트리의 `skills.ponytail.mode/showBand`를 사용한다.
- 빈 화면/새 대화에서는 `newConversation` 의도를 IPC에 실어 원래 활성 대화를 변경하지 않는다. 모드를 바꾸면 원래 대화를 보존하고 초안 세션을 저장·stage한다. 첫 실행은 그 초안을 소비하므로 새 대화 회전에서 모드가 사라지지 않는다. 모드 쓰기에는 시작 예약·DesktopSessionLease를 적용해 시작/중복 클릭/다른 프로세스와 충돌을 거부한다. 문맥을 바꾸는 쓰기와 달리 모드 쓰기는 `withSessionMutation(..., false)`로 write-freshness를 유지한다.
- 현재 세션을 읽지 못하거나 지원하는 형태가 아니면 모드 쓰기를 거부하고 원본 바이트를 유지한다. 일반 조회 명령의 기존 동작을 바꾸지 않는다. Band의 설정 읽기와 모드 조회는 allSettled로 분리해 모드 조회 실패가 명시적 숨김을 뒤집지 않는다.
- `PonytailRunMeter`: run 수명의 경과·실제 usage·관측한 테스트 명령 exit code만 집계한다. 모델의 성공 문장을 증거로 쓰지 않는다. 미보고 usage와 비용은 null, 검증 후 변경은 stale이다. 원문 명령·프롬프트는 영속화하지 않는다.
- 토큰은 `RuntimeSummary.usage`의 생성 요청 사용량이며 별도 summary 비용/토큰과 합친 전체 모델 비용이 아니다. 화면에도 이 범위를 명시한다. 실제 bash→Node 시험의 numeric exitCode로 passed가 되는 경로를 별도 실실행으로 확인한다.
- `PonytailBand`/`ponytailRows`: Home/Code 공통 상태·세션 모드·리뷰/감사 단추·최대 100행 작업 보드·복사. 기존 이벤트 저장/복원 경로를 사용하고 현재 대화에 불러온 기록 범위를 명시한다. 비용·재사용 절감률을 계산해 꾸미지 않는다. 별도 서버·외부 전송은 없다. 숨은 화면은 상태를 다시 읽지 않고 이전 작업공간/세션 응답은 무시한다.

## 사용 예시

설정 › 메모리·지식 › Ponytail 기본 모드에는 **Ponytail 기본 사용** ON/OFF 스위치와 기존 모드 선택이 함께 있다. `PonytailModeControl`은 ON을 `full`, OFF를 `off`로 같은 `skills.ponytail.mode` 키에 저장한다. lite/full/ultra를 고르면 스위치도 ON으로 표시한다. 별도 enabled 플래그나 임시 설정은 만들지 않는다. 설정은 기본 모드이며 대화의 명시 override는 기존 정책대로 우선한다. 대화에서 ‘기본값 따르기’ 또는 `/ponytail reset`을 선택하면 이 기본값이 적용된다. 상태 보드 표시 키와는 독립적이다.

컨트롤은 레지스트리의 enum 선택지·기본값·쓰기 가능 여부를 따른다. 실패 복구와 기본값 초기화는 `RegistrySettingsPanel`이 담당한다. `ponytail-settings-toggle.test.tsx`는 ON/OFF 저장·기존 모드 연동·실패 복원·초기화·보드 설정 격리·비활성 상태를 확인하고, Ponytail E2E의 설정 시나리오는 실제 UI→저장 파일→모델 요청→OFF→재시작을 대조한다.

`DesktopAgentRuntime.runCommand`의 `statusOnly`는 정확히 `/ponytail` 조회에만 허용한다. 자동 폴링은 사용자 명령 감사와 세션 생성 없이 현재 모드를 읽으며, 쓰기 명령에 이 플래그를 붙이면 `PONYTAIL_STATUS_QUERY_REQUIRED`로 거부한다. 프로필 변경 시에는 다음 실행의 세션 회전 정책과 같은 모드를 읽고, 변경은 초안에 저장하여 이전 프로필의 대화를 보존한다. `expectedSessionId`가 실제 대상과 다르면 `PONYTAIL_SESSION_CHANGED`로 쓰기를 거부한다.

`PonytailBand`는 작업공간·세션·프로필을 묶은 키와 요청 순서로 늦은 성공/실패 응답을 무시한다. 실제 모드 변경은 대상 세션 ID를 함께 전달한다. 복사 성공과 클립보드 실패는 각각 번역된 별도 알림으로 표시한다.

설정창에서 `Ponytail 기본 모드`를 full로 바꾸면 새 실행에 지침이 적용된다. `/ponytail off`는 현재 대화만 끄고, `/ponytail reset`은 저장된 기본값을 다시 따른다. 기본값 off(라이브러리 기본값 — 1.7.3 설치 기본값은 `ultra`)에서도 `/ponytail-review src/...`는 한 번만 리뷰 지침을 적용한다. 원본 체크아웃을 사용할 때는 기존 `integrations.plugins.enabled`와 `integrations.plugins.paths`에 해당 폴더를 등록한다. 외부 체크아웃의 skills는 카탈로그에 들어가며, 자동 모드 지침은 검증한 내장 5.3.2를 사용한다.

Band/작업 보드는 Electron Home/Code에 통합했다. CLI·VS Code·VS2022의 공유 CLI 엔진에서는 같은 명령·설정·지침을 사용하며 Claude Code의 Band SDK를 설치하지 않는다. 원본의 전체 프로젝트 통합 Board/원격 webhook/Claude 세션 가져오기 기능은 CONNECT 지원 범위가 아니다. CONNECT 보드는 기존 대화 이력을 사용한다.

## 2026-10-29 후속 개선

- 설치 기본 모드는 `ultra` 다(Plan 180, 사용자 결정). `Settings.load` 의 누락값은 `off` 그대로다.
- `PonytailModeControl`: 스위치 OFF→ON 은 이 화면에서 끄기 직전의 모드로, 없으면 레지스트리 기본값(설치 기본 `ultra`)으로 돌아간다. 종전에는 `full` 고정이었다.
- 데스크톱 스킬 목록(`listSkills`)과 skillId 해석이 런타임 색인과 같은 세션 규칙을 쓴다 — 새 대화는 직전 대화의 `/ponytail` override 를 따른다.
- `/agents` 경로가 세션의 Ponytail override 를 하위 에이전트에 넘긴다.
- stale 판정은 도구 등급 기반이다. 레지스트리가 없으면 `BASE_TOOL_SPECS` 의 읽기 전용 도구만 passed 로 보고 나머지는 stale 로 본다(의도된 거짓 stale — 모르면 신선하다고 말하지 않는다). 파일에 영향이 없는 도구 목록 `NO_WORKSPACE_FILE_EFFECT_TOOLS` 를 `ToolExecutor` 와 공유한다.
- `SkillLoader` 는 `description: >=2…` 처럼 `>` · `|` 로 시작하는 인라인 값을 YAML 블록 지시자로 잘못 해석하지 않는다.
- `THIRD-PARTY-NOTICES.md` 생성기는 버전 · 커밋을 하드코딩하지 않고 동봉 자산의 `upstream.json` · `LICENSE` 에서 읽는다.
- VS2022 옵션 페이지에 Ponytail 기본 모드를 노출한다(생성 옵션 29키).

## 의미 있는 시험

Home/Code 공통 Composer의 controls/gauge는 좁은 창에서 줄바꿈하며 긴 컨텍스트 안내도 컨테이너 폭 안에서 접는다. 실제 780×680, 1024×740, 1280×800에서 전송 버튼 전체가 viewport 안에 있는지 검증한다. 테스트를 느슨하게 바꾸어 잘림을 허용하지 않는다.

펼친 `.ponytail-band`의 높이는 `min(30vh, 240px)`로 제한하고 내부를 스크롤한다. 12개 실행 기록을 쌓으면 780×680 Home의 대화 viewport가 24px로 줄어들던 문제를 방지하며, 긴 컨텍스트 안내가 같이 나오는 경우에도 대화 공간을 남긴다. 기존 보드 데이터·100행 상한·복사·세션/설정 계약은 바뀌지 않는다. Ponytail E2E는 실제 12회 실행 뒤 Home/Code와 세 창 크기에서 대화 viewport 80px 이상·전송 버튼 전체 가시성을 확인한다. 사용자 답변 DOM과 스크린리더용 숨김 낭독 영역은 구분하며 낭독 영역을 답변 중복으로 집계하지 않는다.

- `test/ponytail-addon.test.ts`: 자산 해시/라이선스·여섯 설명·YAML 문단·기존 도구 플러그인 유지·메타데이터 위조 거부·카탈로그/색인 일치·설정/부모 전달·세션 A/B 격리·저장 복원·잘못된 명령·일회성/OFF 지침 제거·usage unknown/zero·실제 테스트 증거.
- `desktop/test/unit/ponytail-host.test.ts` (6건): 공유 명령 분류·실제 에이전트 저장/복원·reset/OFF·초안 보존·동시 변경·손상 파일·자동 조회의 무쓰기·감사 우회 거부·프로필 회전·오래된 대상 ID 거부.
- `desktop/test/component/ponytail-band.test.tsx` (8건): 실제 텍스트/입력 연결·실행 중 차단·숨김·실패 안내·늦은 응답·숨은 화면·100행 상한·복사 성공/실패·대상 세션 ID 전달.
- `desktop/test/e2e/ponytail-addon.spec.ts`: 실제 Electron 화면→IPC→agent→루프백 모델의 요청 본문, 측정 토큰, 두 프로필 전환, Home/Code 반복 이동, OFF, 3개 창 크기, 종료/재실행.

앱 버전은 1.7.3이며 Cowork는 0.6.1을 유지한다. Plan174 시점의 Desktop 비 E2E4,244건/E2E171건 기록은 [당시 보고서](../../Debug/ponytail-addon-implementation-2026-10-27.md)에 보존했다. Plan175의 설정 스위치·보드 높이 보완 뒤에는 전체 루트4,654통과/1skip·heavy38·Desktop 비 E2E4,248건·실제 Electron E2E173/173이 통과했다. 별도 최종 Ponytail3건·표시 대조1건·CLI7프로세스·실제 VS Code 개발 호스트9항목·VS2022 C#345 assertion 결과와 미검증 영역은 [최신 QA 보고서](../../Debug/qa_report_1.7.3_2026-10-27.md)에 기록했다. 과거 Plan166~173의 미해결 인수 항목을 이 기능 시험 통과로 대체하지 않는다.
