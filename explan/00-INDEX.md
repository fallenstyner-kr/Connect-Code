# CONNECT Code — 코드 설명 문서 (explan/)

이 폴더는 저장소 루트의 `code-map.md`와 같은 디렉터리 구조를 따르되, 그보다 훨씬 깊은 수준까지 다룹니다. `code-map.md`가 "이 기능은 어느 파일에 있는지"(한 줄 역할)를 알려준다면, `explan/`은 그 파일 안에 실제로 정의된 함수/클래스의 이름, 입력·출력 파라미터, 그리고 그 함수/클래스가 실행하는 로직을 소스코드를 직접 읽고 정리한 문서입니다.

추가로 `loops/` 하위 폴더에는 이 프로젝트의 4대 자율 실행 루프 — `/autopilot`, `/plan-execute`, `/goal`(및 `/ralph`), `/ultrawork`(내부적으로 `multi-edit`) — 가 여러 파일에 걸쳐 실제로 어떻게 동작하는지를 파일 간 호출 흐름 중심으로 추적한 문서가 있습니다.

## 문서 작성 방식

- 모든 내용은 실제 소스 파일을 직접 읽어 작성했습니다. 함수/클래스 시그니처를 추측하거나 지어내지 않았습니다.
- `code-map.md`는 최신이 아닌 부분이 있습니다(예: `src/engine/runtime/`는 code-map.md에 없는 파일이 실제로는 78개 중 상당수 존재). 이 문서들은 `code-map.md`의 **디렉터리 구조**는 그대로 따르되, **파일 목록은 실제 현재 소스 트리 기준**으로 작성했습니다.
- `src/engine/runtime/`은 실제로 78개 파일이나 되는 가장 큰 디렉터리라, 하나의 문서로 만들지 않고 `06-engine-runtime/` 하위 폴더로 나눠 6개 문서로 분리했습니다(각 문서가 다루는 범위는 아래 표 참고).
- 작업 중 `code-map.md`/기존 문서와 실제 소스가 어긋난 부분을 여러 건 발견했습니다(README.md의 버전 표기가 실제보다 낮음, `latest.json`의 실제 내용이 code-map.md의 설명과 다름, `Skill/SKILL.md`가 code-map.md가 말하는 "Gstack skill"이 아니라 실제로는 "systematic-debugging" 스킬임 등). 각 문서 안에 그대로 기록해 두었습니다.

## 목차

| 문서 | 다루는 범위 |
| --- | --- |
| [01-root-files.md](01-root-files.md) | 저장소 루트 파일(package.json, README.md, Agents.md, CLAUDE.md 등) |
| [02-entrypoints.md](02-entrypoints.md) | `src/extension.ts`(VSIX 진입점), `src/cli.ts`(CLI 진입점) |
| [03-cli.md](03-cli.md) | `src/cli/` — CLI 명령/옵션/렌더러/입력 처리 |
| [04-config.md](04-config.md) | `src/config/` — 설정 스키마, Settings 로드, export/import, secret store |
| [05-providers.md](05-providers.md) | `src/providers/` — LLM provider 추상화, OpenAI-compatible/Anthropic 연동, Smart Router, 요청 동시성 코디네이터 |
| **06-engine-runtime/** (아래 7개) | `src/engine/runtime/` — 대화 실행 루프의 핵심(78개 파일, 6개 문서로 분리) + 그 원장이 쓰는 `src/engine/contextStore/`(07) |
| ├─ [01-conversation-core.md](06-engine-runtime/01-conversation-core.md) | `ConversationRuntime`, 세션/lease/admission, prompt queue, undo, execution journal 등 대화 실행의 심장부 |
| ├─ [02-context-compaction.md](06-engine-runtime/02-context-compaction.md) | 컨텍스트 압축/토큰 예산 — `runContextPreflight` 단일 진입점과 semantic map-reduce compactor |
| ├─ [03-plan-goal.md](06-engine-runtime/03-plan-goal.md) | `/plan-execute`·`/goal` 엔진 — `PlanOrchestrator`, `PlanGraph*`, `GoalRuntime`, 게이트들 |
| ├─ [04-multiedit-parallel.md](06-engine-runtime/04-multiedit-parallel.md) | `/ultrawork`(multi-edit) 엔진 — 병렬 sub-agent 실행, worktree 격리, merge |
| ├─ [05-recovery-reliability.md](06-engine-runtime/05-recovery-reliability.md) | 실패 복구/재시도 정책, 완료 검증 가드(false-COMPLETE 방지) |
| ├─ [06-second-brain-omc.md](06-engine-runtime/06-second-brain-omc.md) | Second Brain(기본 비활성) 파이프라인, 메모리 저장소 3종, OMC 카탈로그 |
| ├─ [07-context-store.md](06-engine-runtime/07-context-store.md) | 컨텍스트 저장소(Plan 168, 기본 꺼짐) — `node:sqlite` 원장 · blob · 백업 · 진단(`src/engine/contextStore/`) |
| ├─ [08-tool-output-gate.md](06-engine-runtime/08-tool-output-gate.md) | 도구 출력 게이트(Plan 169, 기본 꺼짐) — 분류 · 증거 · 암묵 의도 발췌 · envelope · 원본 보관(`src/engine/tools/output/`, `ArtifactRepository`) |
| ├─ [09-context-index-search.md](06-engine-runtime/09-context-index-search.md) | 색인 · 검색 · 복원(Plan 170, 저장소가 켜졌을 때) — 청커 · FTS5 두 벌 · 세대 교체 · `context_search` · `context_restore` · `context_status` |
| ├─ [11-context-store-operations.md](06-engine-runtime/11-context-store-operations.md) | 저장소 운영(Plan 173) — 외부 MCP 사이드카 · 지표 · `stats` · `purge` · 보존 · 구조 벤치 · 기본값 전환 절차 · 런북 · 출처 점검 |
| └─ [10-session-journal-resume.md](06-engine-runtime/10-session-journal-resume.md) | 세션 이벤트 저널 · 재개 스냅샷(Plan 171) · 턴 경계 회상(170 §8.7) — 저장소 · 저널이 켜졌을 때 |
| [07-tools.md](07-tools.md) | `src/engine/tools/` — 도구 등록/실행, Bash/LSP/ast-grep 도구 구현 |
| [08-permissions.md](08-permissions.md) | `src/engine/permissions/` — 권한 정책, critical action 분류, trust store |
| [09-hooks.md](09-hooks.md) | `src/engine/hooks/` — hook 파이프라인(userPromptSubmit 등 라이프사이클, 복구 hook들) |
| [10-mcp.md](10-mcp.md) | `src/engine/mcp/` — MCP client/manager/lifecycle/bridge |
| [11-plugins.md](11-plugins.md) | `src/engine/plugins/` — plugin manifest/loader/sandbox |
| [12-engine-other.md](12-engine-other.md) | `src/engine/agents/`, `memory/`, `net/` |
| [13-ui-core.md](13-ui-core.md) | `src/ui/` 핵심, `commands/`, `quickpicks/`, `slashCommands/SlashCommandRegistry.ts`(등록 구조만; 4대 루프 핸들러는 `loops/` 참고) |
| [14-ui-webview.md](14-ui-webview.md) | `src/ui/webview/` — webview HTML/CSS/JS와 extension host 연결 |
| [15-features-integrations.md](15-features-integrations.md) | `features/`, `context/`, `skills/`, `integrations/`, `auth/`, `grpc/`, `i18n/`, `telemetry/`, `types/` |
| [16-tests.md](16-tests.md) | `test/*.test.ts` 60개 — 검증 대상/헬퍼/테스트 케이스 카탈로그 |
| [17-scripts.md](17-scripts.md) | `scripts/` — 빌드/검증 스크립트 |
| [18-docs-and-state.md](18-docs-and-state.md) | `Plan/`, `Debug/`, `.connect-code/`, `Skill/`, `Import/`, `memory.md`, `Report/` 등 문서/상태 폴더 |
| [19-desktop-gui.md](19-desktop-gui.md) | `desktop/` Electron main/preload/renderer/agent, Code·Cowork 실행 흐름, IPC·asset 보안 경계, release 제한 |
| [20-autonomous-packaged-qa.md](20-autonomous-packaged-qa.md) | `Report/qa1105-autonomous/` — 격리된 패키지 GUI의 경계 입력·반복 조작·저장/복원·작업 간 상태 오염·출시 근거 검증 |
| **loops/** (아래 4개) | 4대 자율 실행 루프의 파일 간 실제 흐름 |
| ├─ [autopilot.md](loops/autopilot.md) | `/autopilot` — intake→ralplan→execution→ralph→ultraqa→report 6단계, 각 단계가 위임하는 실제 엔진 |
| ├─ [plan-execute.md](loops/plan-execute.md) | `/plan-execute` — 분해→`PlanOrchestrator.step()` 실행→완료 검증→resume |
| ├─ [goal.md](loops/goal.md) | `/goal`·`/ralph` — 같은 `goalHandler`를 공유하되 `autonomous` 플래그가 실제로 무엇을 바꾸는지 |
| └─ [ultrawork.md](loops/ultrawork.md) | `/ultrawork`·`/ulw`·`/uw` — 내부적으로 `multi-edit`으로 라우팅되는 구조, `"ultrawork"` workflow kind는 얇은 wrapper임을 코드로 확인 |

## 진입점 parity (VSIX/CLI)

이 문서들이 다루는 `ConversationRuntime`, `PlanOrchestrator`, `GoalRuntime`, `MultiEditOrchestrator` 등은 모두 VSIX와 CLI가 공유하는 단일 런타임(Design Rule 4)입니다. 두 진입점(`src/extension.ts`, `src/cli.ts`)은 이 문서들에서 다루는 엔진을 그대로 재사용하며, 진입점 자체의 차이는 [02-entrypoints.md](02-entrypoints.md)와 [03-cli.md](03-cli.md)에서 다룹니다.
