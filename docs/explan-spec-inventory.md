# explan/ 스펙 인벤토리

이 문서는 `explan/` 폴더의 **모든 파일(69개)**을 읽고, 각 기능/요구사항을 정리한 인벤토리다.
phase-2(갭 분석)의 기준 문서로 사용된다.

- **원본 파일**: `explan/` 문서가 설명하는 **TypeScript/C# 원본 소스 경로**(`src/...`, `desktop/...`, `test/...`, `scripts/...`)
- **기대 동작**: 원본이 실제로 하는 일(문서 요약)
- **인터페이스/입출력**: 주요 함수·클래스·명령·설정 키·메시지 형식
- **explan 참조**: 이 기능을 설명하는 `explan/` 문서 경로

> 참고: 현재 Rust 코드베이스(`RUST/`)는 이 원본의 **일부**만 재구현했다(`RUST/code-map.md` 참조).
> 모든 항목이 Rust에 구현된 것은 아니다 — phase-2에서 갭을 판정한다.

## 0. 문서 인덱스 (explan/ 전체)

| # | explan 파일 | 크기 | 범위 |
|---|---|---|---|
| 0 | `explan/00-INDEX.md` | 8.2KB | 목차 · 문서 작성 방식 |
| 1 | `explan/01-root-files.md` | 9.1KB | 루트 파일(package.json, README, AGENTS.md, CLAUDE.md, version.ts 등) |
| 2 | `explan/02-entrypoints.md` | 5.1KB | `src/extension.ts`(VSIX 진입점) · `src/cli.ts`(CLI 진입점) |
| 3 | `explan/03-cli.md` | 56.4KB | `src/cli/` — CLI 명령/옵션/렌더러/입력 |
| 4 | `explan/04-config.md` | 70.4KB | `src/config/` — 설정 스키마, Settings, secret store, Plan 167~173 키 |
| 5 | `explan/05-providers.md` | 94.6KB | `src/providers/` — LLM provider, Smart Router, SSE, capability probe |
| 6 | `explan/06-engine-runtime/00-overview.md` | 5.9KB | `src/engine/runtime/` 개요 |
| 7 | `explan/06-engine-runtime/01-conversation-core.md` | 169.5KB | ConversationRuntime, 세션/lease/admission, prompt queue, undo, journal |
| 8 | `explan/06-engine-runtime/02-context-compaction.md` | 105.3KB | 컨텍스트 압축/토큰 예산, BlockCompactor, ContinuityCapsule |
| 9 | `explan/06-engine-runtime/03-plan-goal.md` | 85.5KB | PlanOrchestrator, GoalRuntime, PlanGraph, 게이트들 |
| 10 | `explan/06-engine-runtime/04-multiedit-parallel.md` | 63.2KB | MultiEditOrchestrator, 병렬 sub-agent, worktree, merge |
| 11 | `explan/06-engine-runtime/05-plan131-remediation.md` | 6.4KB | Plan 131 자동 구동 보정 |
| 12 | `explan/06-engine-runtime/05-recovery-reliability.md` | 25.9KB | FailureKind, RetryPolicy, RecoveryRecipes, CompletionVerifier |
| 13 | `explan/06-engine-runtime/06-second-brain-omc.md` | 41.4KB | Second Brain 파이프라인, 메모리 저장소, OMC 카탈로그 |
| 14 | `explan/06-engine-runtime/07-context-store.md` | 35.5KB | 컨텍스트 저장소(Plan 168) — SqliteDriver, ContextStore, MessageLedger |
| 15 | `explan/06-engine-runtime/08-tool-output-gate.md` | 16.1KB | 도구 출력 게이트(Plan 169) — ToolOutputGate, envelope |
| 16 | `explan/06-engine-runtime/09-context-index-search.md` | 17.4KB | 색인·검색·복원(Plan 170) — FTS5, context_search/restore |
| 17 | `explan/06-engine-runtime/10-session-journal-resume.md` | 12.0KB | 세션 이벤트 저널·재개 스냅샷(Plan 171) |
| 18 | `explan/06-engine-runtime/11-context-store-operations.md` | 24.8KB | 저장소 운영(Plan 173) — MCP 사이드카, stats, purge, bench |
| 19 | `explan/06-engine-runtime/12-plan166-completion.md` | 18.3KB | Plan 166 이후 보완 구현 계약 |
| 20 | `explan/06-engine-runtime/13-gap-closure.md` | 7.8KB | Plan 166~173 잔여 차이 보완 |
| 21 | `explan/06-engine-runtime/14-ponytail-addon.md` | 12.7KB | Ponytail 애드온 호환 |
| 22 | `explan/06-engine-runtime/15-windows-worker-release-readiness.md` | 7.3KB | Windows standalone worker(Plan 176) |
| 23 | `explan/07-tools.md` | 140.2KB | `src/engine/tools/` — 도구 등록/실행, Bash/LSP/ast-grep/cowork |
| 24 | `explan/08-permissions.md` | 19.3KB | `src/engine/permissions/` — 권한 정책, critical 분류, trust store |
| 25 | `explan/09-hooks.md` | 42.2KB | `src/engine/hooks/` — hook 파이프라인 |
| 26 | `explan/10-mcp.md` | 20.7KB | `src/engine/mcp/` — MCP client/manager/lifecycle/bridge |
| 27 | `explan/11-plugins.md` | 6.3KB | `src/engine/plugins/` — plugin manifest/loader/sandbox |
| 28 | `explan/12-engine-other.md` | 17.0KB | `src/engine/agents/`, `memory/`, `net/` |
| 29 | `explan/13-ui-core.md` | 51.3KB | `src/ui/` 핵심, commands, quickpicks, slashCommands |
| 30 | `explan/14-ui-webview.md` | 50.5KB | `src/ui/webview/` — webview HTML/CSS/JS |
| 31 | `explan/15-features-integrations.md` | 54.8KB | features, context, skills, integrations, auth, grpc, i18n, telemetry |
| 32 | `explan/16-tests.md` | 453.0KB | `test/*.test.ts` 60개 — 테스트 카탈로그 |
| 33 | `explan/17-scripts.md` | 32.1KB | `scripts/` — 빌드/검증 스크립트 |
| 34 | `explan/18-desktop-b11-cw019-lsp-p2.md` | 11.6KB | Desktop B-11/CW-019/LSP/P2 |
| 35 | `explan/18-docs-and-state.md` | 17.3KB | 문서/런타임 상태 폴더(Plan/, Debug/, .connect-code/, memory.md 등) |
| 36 | `explan/19-desktop-gui.md` | 187.7KB | Desktop GUI와 Cowork 실행 구조 |
| 37 | `explan/20-autonomous-packaged-qa.md` | 6.6KB | 격리 실행본 GUI QA |
| 38 | `explan/20-final-hardening.md` | 2.6KB | Final hardening notes |
| 39 | `explan/21-runtime-stability.md` | 16.3KB | Runtime stability hardening |
| 40 | `explan/22-plan37-desktop-refinements.md` | 4.3KB | Plan 37 desktop refinement |
| 41 | `explan/23-cowork-project-folder-deletion.md` | 3.7KB | Cowork project/folder deletion |
| 42 | `explan/24-capability-manifest-and-managed-mcp.md` | 4.1KB | Capability Manifest and Managed MCP |
| 43 | `explan/25-cowork-file-browser-and-mcp-office-export.md` | 2.7KB | Cowork file browser and MCP office export |
| 44 | `explan/26-cowork-project-recreation-input-state.md` | 1.3KB | Cowork project recreation input-state |
| 45 | `explan/27-cowork-composer-lock-and-job-lifecycle.md` | 18.8KB | Cowork composer lock, job lifecycle, tool outcome |
| 46 | `explan/28-in-process-office-export.md` | 7.1KB | In-process PPTX/XLSX export |
| 47 | `explan/29-capability-manifest-and-mcp-operation-policy.md` | 11.6KB | Capability manifest layer and MCP operation policy |
| 48 | `explan/30-mcp-protocol-zones-router-delegation.md` | 10.9KB | MCP protocol, execution zones, router lifecycle, delegation |
| 49 | `explan/31-wiring-modules-into-execution-paths.md` | 9.8KB | Wiring capability/MCP modules into execution paths |
| 50 | `explan/32-code-centre-pane-tab-group.md` | 16.8KB | Code 중앙 단일 창과 탭 그룹 |
| 51 | `explan/33-packaged-e2e-verification.md` | 5.7KB | 패키지된 실행 파일 E2E 검증 |
| 52 | `explan/34-installer-lifecycle-verification.md` | 8.4KB | Installer 산출물과 설치 수명주기 검증 |
| 53 | `explan/35-audit-2026-08-06-workspace-switch-and-live-settings.md` | 8.8KB | 전수 재감사 — 작업공간 전환 데이터 손실 |
| 54 | `explan/36-repeat-verification-and-e2e-teardown-root-cause.md` | 18.2KB | 기능별 반복 실행 검증, E2E teardown |
| 55 | `explan/37-mcp-feature-verification.md` | 9.1KB | MCP 기능 동작 검증 |
| 56 | `explan/38-local-mcp-execution-implementation.md` | 17.5KB | MCP 로컬 실행 구현 |
| 57 | `explan/39-reachability-gates-and-cowork-ui-wiring.md` | 10.1KB | 도달성 게이트와 Cowork UI 배선 |
| 58 | `explan/40-native-builtin-tools-phase0-2.md` | 17.7KB | 네이티브 내장 도구 Phase 0~3 |
| 59 | `explan/41-comfyui-image-sidecar.md` | 5.8KB | ComfyUI Image MCP 사이드카 |
| 60 | `explan/42-e2e-failure-classification.md` | 22.9KB | E2E 간헐 실패 — 원인 구분 계측 |
| 61 | `explan/43-full-verification-report-2026-08-12.md` | 8.5KB | 전 계층 검증 보고서 |
| 62 | `explan/loops/autopilot.md` | 20.9KB | `/autopilot` 루프 |
| 63 | `explan/loops/goal.md` | 24.7KB | `/goal`, `/ralph` 루프 |
| 64 | `explan/loops/plan131-auto-drive.md` | 1.2KB | Plan 131 auto-drive loop notes |
| 65 | `explan/loops/plan-execute.md` | 26.1KB | `/plan-execute` 루프 |
| 66 | `explan/loops/ultrawork.md` | 20.8KB | `/ultrawork`(multi-edit) 루프 |

---

## 1. 루트 파일 (explan/01-root-files.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 패키지 메타 | `package.json` | 버전, 의존성, 스크립트 정의 | `version`, `scripts` |
| 버전 동기화 | `src/version.ts` | `package.json`과 버전 일치 | `VERSION` 상수 |
| 확장 매니페스트 | `package.nls.json`, `package.nls.ko.json` | 다국어 라벨 | JSON 키-값 |
| 라이선스 | `LICENSE` | MIT 라이선스 | — |
| AGENTS.md | `AGENTS.md` | 에이전트 규칙 | Markdown |
| CLAUDE.md | `CLAUDE.md` | Claude Code용 규칙 | Markdown |
| README | `README.md` | 프로젝트 설명 | Markdown |

## 2. 진입점 (explan/02-entrypoints.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| VSIX 진입점 | `src/extension.ts` | VS Code extension activate/deactivate, RuntimeController 생성 | `activate(context)`, `deactivate()` |
| CLI 진입점 | `src/cli.ts` | CLI 명령 파싱, 엔진 실행 | `main(argv)` |

## 3. CLI (explan/03-cli.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| CLI 메인 | `src/cli/main.ts` | 명령 라우팅(run, doctor, models, ui-*) | `main(args)` |
| CLI 하네스 | `src/cli/CliHarness.ts` | CLI 실행 환경 설정 | `CliHarness` |
| CLI 설정 | `src/cli/CliSettings.ts` | CLI 설정 로드 | `loadSettings()` |
| 권한 프롬프터 | `src/cli/CliPermissionPrompter.ts` | CLI에서 권한 승인/거부 입력 | `prompt(tool, input)` |
| 질문 핸들러 | `src/cli/CliQuestionHandler.ts` | CLI에서 질문/답변 | `ask(question, choices)` |
| JSON 렌더러 | `src/cli/jsonRenderer.ts` | JSON Lines 출력 | `render(event)` |
| TTY 렌더러 | `src/cli/ttyRenderer.ts` | 터미널 출력(색상, 스피너) | `render(event)` |
| readLine | `src/cli/readLine.ts` | stdin 읽기 | `readLine()` |
| StdinArbiter | `src/cli/StdinArbiter.ts` | stdin 접근 중재 | `acquire()`, `release()` |

## 4. 설정 (explan/04-config.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 설치 기본값 | `src/config/InstallationDefaults.ts` | 첫 실행 기본 설정 | `getDefaults()` |
| 설정 스키마 | `src/config/schema.ts` | 설정 키 정의, 타입 | `FileSettings` interface |
| Settings 로드 | `src/config/Settings.ts` | 파일→환경→기본값 우선순위 로드 | `Settings.load(path)` |
| 설정 가드 | `src/config/settingsRegistry.ts`, `workspaceGuardedConfiguration.ts` | 작업공간 설정 보호 | `registerGuard()` |
| 설정 이식 | `src/config/SettingsPortability.ts` | 설정 export/import | `export()`, `import()` |
| Secret Store | `src/config/SecretStore.ts`, `VsCodeSecretStore.ts` | API 키 저장(암호화) | `get(key)`, `set(key, val)` |
| Goal/Plan 상한 | — | 토큰/iteration 상한 | `maxIterations`, `maxTokens` |
| Plan 167~173 키 | — | 컨텍스트 저장소, 도구 출력 게이트, 색인, 압축 블록, 운영 키 | 설정 JSON 키 |

## 5. 프로바이더 (explan/05-providers.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 타입 | `src/providers/types.ts` | Provider, ToolCall, Turn 인터페이스 | `Provider` interface |
| 팩토리 | `src/providers/ProviderFactory.ts` | engine별 Provider 생성 | `create(settings)` |
| 요청 코디네이터 | `src/providers/ProviderRequestCoordinator.ts` | 동시 요청 관리 | `coordinator.enqueue()` |
| OpenAI-compat | `src/providers/OpenAICompatProvider.ts` | `/v1/chat/completions` SSE | `chat(messages, tools)` |
| Anthropic | `src/providers/AnthropicProvider.ts` | `/v1/messages` SSE | `chat(messages, tools)` |
| Smart Router | `src/providers/SmartRoutingProvider.ts` | 모델별 라우팅 | `route(model, messages)` |
| MessageAdapter | `src/providers/MessageAdapter.ts` | 메시지 형식 변환 | `adapt(messages)` |
| ToolCallBridge | `src/providers/toolCallBridge.ts` | 도구 호출 브리지 | `bridge(call)` |
| ToolMapping | `src/providers/toolMapping.ts` | 도구 스키마 매핑 | `map(schemas)` |
| SSE 파서 | `src/providers/sseParser.ts` | SSE 스트림 파싱 | `parse(stream)` |
| ThinkSplitter | `src/providers/InlineThinkSplitter.ts` | thinking 블록 분리 | `split(text)` |
| CapabilityProbe | `src/providers/ServerCapabilityProbe.ts` | 서버 기능 탐지 | `probe(baseUrl)` |
| ProviderFetch | `src/providers/ProviderFetch.ts` | HTTP fetch 래퍼 | `fetch(url, opts)` |
| ModelListCache | `src/providers/ModelListCache.ts` | 모델 목록 캐시 | `get(baseUrl)` |
| PromptCacheStats | `src/providers/PromptCacheStats.ts` | 프롬프트 캐시 통계 | `stats()` |
| URL 유틸 | `src/providers/url.ts` | URL 정규화 | `normalize(url)` |

## 6. Engine Runtime — Conversation Core (explan/06-engine-runtime/01-conversation-core.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ConversationRuntime | `src/engine/runtime/ConversationRuntime.ts` | 대화 실행 루프의 심장부 | `run(prompt)`, `stop()` |
| RuntimeController | `src/engine/runtime/RuntimeController.ts` | 런타임 제어(시작/중지/재개) | `start()`, `stop()`, `resume()` |
| RuntimeContinuation | `src/engine/runtime/RuntimeContinuation.ts` | 대화 연속성 | `continue()` |
| createRuntimeEnvironment | `src/engine/runtime/createRuntimeEnvironment.ts` | 런타임 환경 생성 | `create(settings)` |
| Session | `src/engine/runtime/Session.ts` | 세션 관리 | `load()`, `save()` |
| MessageTypes | `src/engine/runtime/MessageTypes.ts` | 메시지 타입 정의 | TypeScript types |
| SessionMutationCoordinator | `src/engine/runtime/SessionMutationCoordinator.ts` | 세션 변경 중재 | `coordinator.mutate()` |
| RunLeaseSidecar | `src/engine/runtime/RunLeaseSidecar.ts` | 실행 리즈 관리 | `acquire()`, `release()` |
| RunAdmissionCoordinator | `src/engine/runtime/RunAdmissionCoordinator.ts` | 실행 허가 | `admit()` |
| PromptQueue | `src/engine/runtime/PromptQueue.ts` | 프롬프트 대기열 | `enqueue()`, `dequeue()` |
| QueuedPromptContext | `src/engine/runtime/QueuedPromptContext.ts` | 대기 프롬프트 컨텍스트 | `getContext()` |
| AppliedSkillContext | `src/engine/runtime/AppliedSkillContext.ts` | 적용된 스킬 컨텍스트 | `getSkill()` |
| HookContextMarker | `src/engine/runtime/HookContextMarker.ts` | 훅 컨텍스트 마커 | `mark()` |
| AgentCancellationRegistry | `src/engine/runtime/AgentCancellationRegistry.ts` | 에이전트 취소 등록 | `register()`, `cancel()` |
| BackgroundCancellationRegistry | `src/engine/runtime/BackgroundCancellationRegistry.ts` | 백그라운드 취소 | `register()`, `cancel()` |
| RunMutationTracker | `src/engine/runtime/RunMutationTracker.ts` | 실행 변경 추적 | `track()` |
| RunUndoManager | `src/engine/runtime/RunUndoManager.ts` | 실행 undo | `undo()`, `redo()` |
| RunUndoStore | `src/engine/runtime/RunUndoStore.ts` | undo 저장 | `save()`, `load()` |
| ExecutionJournal | `src/engine/runtime/ExecutionJournal.ts` | 실행 저널 | `append(event)` |
| ExecutionLogStore | `src/engine/runtime/ExecutionLogStore.ts` | 실행 로그 저장 | `write(log)` |
| LogRedaction | `src/engine/runtime/LogRedaction.ts` | 로그 마스킹 | `redact(text)` |
| RunExecutionLog | `src/engine/runtime/RunExecutionLog.ts` | 실행 로그 | `log(event)` |
| ExecutionTrace | `src/engine/runtime/ExecutionTrace.ts` | 실행 추적 | `trace(event)` |
| DuplicateReadShadow | `src/engine/runtime/DuplicateReadShadow.ts` | 중복 read_file 그림자 | `shadow(path)` |
| WorkspaceDataPaths | `src/engine/runtime/WorkspaceDataPaths.ts` | 작업공간 데이터 경로 | `getPaths()` |
| WorkspaceDataMigration | `src/engine/runtime/WorkspaceDataMigration.ts` | 데이터 마이그레이션 | `migrate()` |

## 7. Engine Runtime — Context Compaction (explan/06-engine-runtime/02-context-compaction.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ContextPreflight | `src/engine/runtime/ContextPreflight.ts` | 컨텍스트 사전 검사 | `preflight(messages)` |
| ContextBudgetPlanner | `src/engine/runtime/ContextBudgetPlanner.ts` | 토큰 예산 계획 | `plan(budget)` |
| ContextWindowRegistry | `src/engine/runtime/ContextWindowRegistry.ts` | 컨텍스트 창 등록 | `register(model, window)` |
| TokenCalibration | `src/engine/runtime/TokenCalibration.ts` | 토큰 보정 | `calibrate(text)` |
| TokenCalibrationStore | `src/engine/runtime/TokenCalibrationStore.ts` | 보정 값 저장 | `save()`, `load()` |
| PreSendBudgetGate | `src/engine/runtime/PreSendBudgetGate.ts` | 송신 전 예산 게이트 | `gate(messages)` |
| KnownWindowBounds | `src/engine/runtime/KnownWindowBounds.ts` | 알려진 창 한도 | `getBounds(model)` |
| ContextCompactor | `src/engine/runtime/ContextCompactor.ts` | 컨텍스트 압축 | `compact(messages)` |
| ContinuityCapsule | `src/engine/runtime/ContinuityCapsule.ts` | 연속성 캡슐 | `create()`, `restore()` |
| BlockCompactor | `src/engine/runtime/BlockCompactor.ts` | 블록 모드 압축(Plan 172) | `compactBlocks(blocks)` |
| CoverageLedger | `src/engine/runtime/CoverageLedger.ts` | 커버리지 원장 | `record()` |
| CompactionAnchor | `src/engine/runtime/CompactionAnchor.ts` | 압축 앵커 | `anchor()` |
| SyntheticTurn | `src/engine/runtime/SyntheticTurn.ts` | 합성 턴 | `isRealUserTurn(msg)` |
| AutoCompact | `src/engine/runtime/AutoCompact.ts` | 자동 압축 | `autoCompact(messages)` |
| PhaseBoundaryTelemetry | `src/engine/runtime/PhaseBoundaryTelemetry.ts` | 페이즈 경계 텔레메트리 | `emit(event)` |
| AtomicFile | `src/engine/runtime/AtomicFile.ts` | 원자 파일 쓰기 | `write(path, data)` |
| UsageLedger | `src/engine/runtime/UsageLedger.ts` | 사용량 원장 | `record(usage)` |

## 8. Engine Runtime — Plan & Goal (explan/06-engine-runtime/03-plan-goal.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| PlanOrchestrator | `src/engine/runtime/PlanOrchestrator.ts` | 플랜 오케스트레이션 | `step()` |
| PlanGraph | `src/engine/runtime/PlanGraph.ts` | 플랜 그래프 | `create()`, `execute()` |
| PlanGraphNodes | `src/engine/runtime/PlanGraphNodes.ts` | 노드 정의 | TypeScript types |
| PlanGraphBackend | `src/engine/runtime/PlanGraphBackend.ts` | 그래프 백엔드 | `backend.execute()` |
| PlanGraphCheckpointer | `src/engine/runtime/PlanGraphCheckpointer.ts` | 체크포인트 | `save()`, `restore()` |
| PlanStore | `src/engine/runtime/PlanStore.ts` | 플랜 저장 | `create()`, `load()` |
| PlanFirstGuard | `src/engine/runtime/PlanFirstGuard.ts` | 플랜 우선 게이트 | `guard()` |
| PlanPrompt | `src/engine/runtime/PlanPrompt.ts` | 플랜 프롬프트 | `build()` |
| GoalRuntime | `src/engine/runtime/GoalRuntime.ts` | 목표 실행 루프 | `iterate()` |
| GoalStore | `src/engine/runtime/GoalStore.ts` | 목표 저장 | `save()`, `load()` |
| GoalPrompt | `src/engine/runtime/GoalPrompt.ts` | 목표 프롬프트 | `build()` |
| PendingGate | `src/engine/runtime/PendingGate.ts` | 대기 게이트 | `gate()` |
| AmbiguityGate | `src/engine/runtime/AmbiguityGate.ts` | 모호성 게이트 | `gate()` |
| WorkflowStore | `src/engine/runtime/WorkflowStore.ts` | 워크플로 저장(ralph 전용) | `save()`, `load()` |

## 9. Engine Runtime — Multi-Edit & Parallel (explan/06-engine-runtime/04-multiedit-parallel.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| MultiEditOrchestrator | `src/engine/runtime/MultiEditOrchestrator.ts` | 멀티-에딧 오케스트레이션 | `execute()` |
| MultiEditStore | `src/engine/runtime/MultiEditStore.ts` | 멀티-에딧 저장 | `save()`, `load()` |
| MultiEditPrompt | `src/engine/runtime/MultiEditPrompt.ts` | 멀티-에딧 프롬프트 | `build()` |
| ParallelAgentCoordinator | `src/engine/runtime/ParallelAgentCoordinator.ts` | 병렬 에이전트 코디네이션 | `coordinate()` |
| BackgroundTaskQueue | `src/engine/runtime/BackgroundTaskQueue.ts` | 백그라운드 작업 큐 | `enqueue()`, `dequeue()` |
| BackgroundWorker | `src/engine/runtime/BackgroundWorker.ts` | 백그라운드 워커 | `execute(task)` |
| SubagentRunner | `src/engine/runtime/SubagentRunner.ts` | 서브에이전트 실행 | `run(task)` |
| InProcessTeammateTask | `src/engine/runtime/InProcessTeammateTask.ts` | 인프로세스 팀원 작업 | `execute()` |
| WorktreeManager | `src/engine/runtime/WorktreeManager.ts` | 워크트리 관리 | `create()`, `merge()` |
| WorkerHeartbeat | `src/engine/runtime/WorkerHeartbeat.ts` | 워커 하트비트 | `beat()` |
| WorkerTaskStore | `src/engine/runtime/WorkerTaskStore.ts` | 워커 작업 저장 | `save()`, `load()` |
| MergeCoordinator | `src/engine/runtime/MergeCoordinator.ts` | 병합 코디네이션 | `merge()` |

## 10. Engine Runtime — Recovery & Reliability (explan/06-engine-runtime/05-recovery-reliability.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| FailureKind | `src/engine/runtime/FailureKind.ts` | 실패 종류 분류 | enum |
| RetryPolicy | `src/engine/runtime/RetryPolicy.ts` | 재시도 정책 | `shouldRetry(failure)` |
| RecoveryRecipes | `src/engine/runtime/RecoveryRecipes.ts` | 복구 레시피 | `recover(failure)` |
| RecoveryLedger | `src/engine/runtime/RecoveryLedger.ts` | 복구 원장 | `record()` |
| DriveRecoveryLedger | `src/engine/runtime/DriveRecoveryLedger.ts` | 드라이브 복구 원장 | `record()` |
| CompletionVerifier | `src/engine/runtime/CompletionVerifier.ts` | 완료 검증 | `verify(result)` |
| SemanticVerifier | `src/engine/runtime/SemanticVerifier.ts` | 의미적 검증 | `verify(text)` |
| RunHistoryService | `src/engine/runtime/RunHistoryService.ts` | 실행 이력 서비스 | `getHistory()` |

## 11. Engine Runtime — Second Brain / OMC (explan/06-engine-runtime/06-second-brain-omc.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| OkfVaultStore | `src/engine/runtime/OkfVaultStore.ts` | OKF 볼트 저장 | `save()`, `query()` |
| BrainEmbedder | `src/engine/runtime/BrainEmbedder.ts` | 임베딩 | `embed(text)` |
| BrainVectorStore | `src/engine/runtime/BrainVectorStore.ts` | 벡터 저장 | `search(query)` |
| BrainGraph | `src/engine/runtime/BrainGraph.ts` | 그래프 | `traverse()` |
| OpenKbCompiler | `src/engine/runtime/OpenKbCompiler.ts` | KB 컴파일 | `compile()` |
| VaultIndexRetriever | `src/engine/runtime/VaultIndexRetriever.ts` | 볼트 인덱스 검색 | `retrieve(query)` |
| NotepadStore | `src/engine/runtime/NotepadStore.ts` | 개인 메모리 | `save()`, `load()` |
| ProjectMemoryStore | `src/engine/runtime/ProjectMemoryStore.ts` | 프로젝트 메모리 | `save()`, `load()` |
| SharedMemoryStore | `src/engine/runtime/SharedMemoryStore.ts` | 공유 메모리 | `save()`, `load()` |
| OmcAgentCatalog | `src/engine/runtime/OmcAgentCatalog.ts` | OMC 에이전트 카탈로그 | `list()` |
| OmcSkillRegistry | `src/engine/runtime/OmcSkillRegistry.ts` | OMC 스킬 레지스트리 | `register()`, `lookup()` |
| OmcHookCatalog | `src/engine/runtime/OmcHookCatalog.ts` | OMC 훅 카탈로그 | `list()` |
| GeneratedSkillStore | `src/engine/runtime/GeneratedSkillStore.ts` | 생성된 스킬 저장 | `save()`, `load()` |
| WikiStore | `src/engine/runtime/WikiStore.ts` | 위키 저장 | `save()`, `query()` |
| NotificationStore | `src/engine/runtime/NotificationStore.ts` | 알림 저장 | `notify()` |
| RateLimitWaitStore | `src/engine/runtime/RateLimitWaitStore.ts` | 레이트리밋 대기 | `wait()` |
| CcgAdvisor | `src/engine/runtime/CcgAdvisor.ts` | CCG 조언 | `advise()` |

## 12. Engine Runtime — Context Store (explan/06-engine-runtime/07-context-store.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| SqliteDriver | `src/engine/contextStore/SqliteDriver.ts` | SQLite 드라이버 | `query()`, `execute()` |
| ContextStore | `src/engine/contextStore/ContextStore.ts` | 컨텍스트 저장소 | `store()`, `retrieve()` |
| MessageLedger | `src/engine/contextStore/MessageLedger.ts` | 메시지 원장 | `sync()` |
| LedgerRedaction | `src/engine/contextStore/LedgerRedaction.ts` | 원장 마스킹 | `redact()` |
| CanonicalMessage | `src/engine/contextStore/CanonicalMessage.ts` | 정규 메시지 | TypeScript type |

## 13. Engine Runtime — Tool Output Gate (explan/06-engine-runtime/08-tool-output-gate.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ToolOutputGate | `src/engine/tools/output/ToolOutputGate.ts` | 도구 출력 게이트 | `process(input)` |
| resolveToolOutputProfile | — | 출력 프로파일 해석 | `resolve(setting, window)` |
| envelope | — | 출력 envelope | `{artifactId, lines, ...}` |

## 14. Engine Runtime — Context Index/Search (explan/06-engine-runtime/09-context-index-search.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| FTS 색인 | `src/engine/contextStore/` | FTS5 색인 | `index()`, `search()` |
| context_search | — | 도구: 컨텍스트 검색 | `search(queries)` |
| context_restore | — | 도구: 컨텍스트 복원 | `restore(id)` |
| context_status | — | 도구: 컨텍스트 상태 | `status()` |

## 15. Engine Runtime — Session Journal/Resume (explan/06-engine-runtime/10-session-journal-resume.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 세션 이벤트 저널 | `src/engine/runtime/` | 이벤트 기록 | `append(event)` |
| 재개 스냅샷 | `src/engine/runtime/` | 클라이언트별 스냅샷 | `snapshot()`, `restore()` |
| 턴 경계 회상 | `src/engine/runtime/` | 턴 경계 회상 | `recall()` |

## 16. Engine Runtime — Context Store Operations (explan/06-engine-runtime/11-context-store-operations.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| MCP 사이드카 | `server.cjs` | 외부 MCP 클라이언트용 | MCP protocol |
| metrics | — | 관측 지표 | `stats()` |
| purge | — | 정리/보존 | `purge()` |
| bench | — | 구조 벤치 | `bench()` |

## 17. Engine Runtime — Plan 166 Completion (explan/06-engine-runtime/12-plan166-completion.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 최근 원문 보호 | — | 원문 보호 통계 | — |
| Desktop 소유권 | — | 블록 수명 관리 | — |
| 파일 출처/변경 감지 | — | 출처 추적 | — |
| 메모리/strict reasoning | — | reasoning echo | — |
| 대용량 스트리밍 | — | 안전한 스트리밍 | — |
| 재개/계획 교차 확인 | — | 재개 시 교차 확인 | — |
| VS Code 결과 보기 | — | 결과 표시/검증 | — |

## 18. Engine Runtime — Gap Closure (explan/06-engine-runtime/13-gap-closure.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 요약 시도 계측 | — | 요약 시도 측정 | — |
| 요약 실패 보호 | — | 실패 시 보호 | — |
| 검색 비교 | — | 검색 결과 비교 | — |

## 19. Engine Runtime — Ponytail Addon (explan/06-engine-runtime/14-ponytail-addon.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| Ponytail 애드온 | — | Ponytail 모드 호환 | `/ponytail lite|full|ultra` |

## 20. Engine Runtime — Windows Worker (explan/06-engine-runtime/15-windows-worker-release-readiness.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| Windows standalone worker | — | Windows 워커 호환 | — |

## 21. Tools (explan/07-tools.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ToolRegistry | `src/engine/tools/ToolRegistry.ts` | 도구 등록 | `register(tool)`, `list()` |
| ToolExecutor | `src/engine/tools/ToolExecutor.ts` | 도구 실행 | `execute(name, input)` |
| WriteFreshnessMemory | `src/engine/tools/WriteFreshnessMemory.ts` | 쓰기 신선도 메모리 | `check(path)` |
| ToolVisibilityPolicy | `src/engine/tools/ToolVisibilityPolicy.ts` | 도구 가시성 정책 | `visible(name)` |
| specs | `src/engine/tools/specs.ts` | 도구 스키마 | TypeScript types |
| ToolName | `src/engine/tools/ToolName.ts` | 도구 이름 | enum |
| EditInput | `src/engine/tools/EditInput.ts` | 편집 입력 | TypeScript type |
| UnifiedPatch | `src/engine/tools/UnifiedPatch.ts` | 통합 패치 | `apply(patch)` |
| UserQuestion | `src/engine/tools/UserQuestion.ts` | 사용자 질문 | `ask(question)` |
| SchemaValidator | `src/engine/tools/SchemaValidator.ts` | 스키마 검증 | `validate(input)` |
| baseTools | `src/engine/tools/impls/baseTools.ts` | 기본 도구(read_file, list_dir, bash, etc.) | `execute()` |
| extraTools | `src/engine/tools/impls/extraTools.ts` | 추가 도구 | `execute()` |
| RegistryTools | `src/engine/tools/impls/RegistryTools.ts` | 레지스트리 도구 | `execute()` |
| WebSearch | `src/engine/tools/impls/WebSearch.ts` | 웹 검색 | `search(query)` |
| skillMcpTools | `src/engine/tools/impls/skillMcpTools.ts` | 스킬 MCP 도구 | `execute()` |
| delegateTaskTool | `src/engine/tools/impls/delegateTaskTool.ts` | 위임 작업 도구 | `delegate(task)` |
| backgroundDelegationTools | `src/engine/tools/impls/backgroundDelegationTools.ts` | 백그라운드 위임 | `delegate(task)` |
| BashValidation | `src/engine/tools/impls/Bash/BashValidation.ts` | bash 검증 | `validate(cmd)` |
| CommandEnvironment | `src/engine/tools/impls/Bash/CommandEnvironment.ts` | 명령 환경 | `env()` |
| ShellFreeCommand | `src/engine/tools/impls/Bash/ShellFreeCommand.ts` | 셸-free 명령 | `execute(cmd)` |
| PlatformCommandRunner | `src/engine/tools/impls/Bash/PlatformCommandRunner.ts` | 플랫폼 명령 실행 | `run(cmd)` |
| documentTools | `src/engine/tools/impls/cowork/documentTools.ts` | Cowork 문서 도구 | `execute()` |
| LspAdapter | `src/engine/tools/impls/Lsp/LspAdapter.ts` | LSP 어댑터 | `query()` |
| LspDegradedAdapter | `src/engine/tools/impls/Lsp/LspDegradedAdapter.ts` | LSP 저하 어댑터 | `query()` |
| LspVsCodeAdapter | `src/engine/tools/impls/Lsp/LspVsCodeAdapter.ts` | LSP VS Code 어댑터 | `query()` |
| lspTools | `src/engine/tools/impls/Lsp/lspTools.ts` | LSP 도구 | `execute()` |
| AstGrepRunner | `src/engine/tools/impls/AstGrep/AstGrepRunner.ts` | ast-grep 실행 | `search(pattern)` |
| astGrepTools | `src/engine/tools/impls/AstGrep/astGrepTools.ts` | ast-grep 도구 | `execute()` |
| workspacePathGuard | `src/engine/tools/impls/workspacePathGuard.ts` | 작업공간 경로 가드 | `guard(path)` |
| filesystemExtras | `src/engine/tools/impls/filesystemExtras.ts` | 파일시스템 추가(move_path, etc.) | `execute()` |
| NativeToolProvider | `src/engine/tools/NativeToolProvider.ts` | 네이티브 도구 프로바이더 | `provide()` |
| officeTools | `src/engine/tools/impls/office/officeTools.ts` | 오피스 도구(xlsx, pptx) | `execute()` |
| ooxmlRead | `src/cowork/office/ooxmlRead.ts` | OOXML 읽기 | `read(path)` |
| xlsxBuild/Read | `src/cowork/office/xlsxBuild.ts`, `xlsxRead.ts` | XLSX 생성/읽기 | `build()`, `read()` |
| pptxBuild/Read | `src/cowork/office/pptxBuild.ts`, `pptxRead.ts` | PPTX 생성/읽기 | `build()`, `read()` |
| xmlScan | `src/cowork/office/xmlScan.ts` | XML 스캔 | `scan()` |

## 22. Permissions (explan/08-permissions.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| PermissionPolicy | `src/engine/permissions/PermissionPolicy.ts` | 권한 정책 | `check(tool, input)` |
| SensitivePath | `src/engine/permissions/SensitivePath.ts` | 민감 경로 | `isSensitive(path)` |
| PermissionPrompter | `src/engine/permissions/PermissionPrompter.ts` | 권한 프롬프터 | `prompt(tool, input)` |
| CriticalActionClassifier | `src/engine/permissions/CriticalActionClassifier.ts` | critical 분류 | `classify(tool, input)` |
| TrustStore | `src/engine/permissions/TrustStore.ts` | 신뢰 저장 | `trust()`, `untrust()` |
| NonInteractiveEnvironment | `src/engine/permissions/NonInteractiveEnvironment.ts` | 비대화형 환경 | `isNonInteractive()` |

## 23. Hooks (explan/09-hooks.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| types | `src/engine/hooks/types.ts` | 훅 타입 | TypeScript types |
| HookRegistry | `src/engine/hooks/HookRegistry.ts` | 훅 등록 | `register(hook)` |
| HookExecutor | `src/engine/hooks/HookExecutor.ts` | 훅 실행 | `execute(event)` |
| ContextInjectionHook | `src/engine/hooks/impls/ContextInjectionHook.ts` | 컨텍스트 주입 | `inject()` |
| ContextInjectionCollector | `src/engine/hooks/impls/ContextInjectionCollector.ts` | 컨텍스트 수집 | `collect()` |
| RulesInjectorHook | `src/engine/hooks/impls/RulesInjectorHook.ts` | 규칙 주입 | `inject()` |
| MemoryContextHook | `src/engine/hooks/impls/MemoryContextHook.ts` | 메모리 컨텍스트 | `inject()` |
| ToolOutputTruncatorHook | `src/engine/hooks/impls/ToolOutputTruncatorHook.ts` | 도구 출력 절단 | `truncate()` |
| EditErrorRecoveryHook | `src/engine/hooks/impls/EditErrorRecoveryHook.ts` | 편집 오류 복구 | `recover()` |
| EmptyResponseRecoveryHook | `src/engine/hooks/impls/EmptyResponseRecoveryHook.ts` | 빈 응답 복구 | `recover()` |
| IncompleteResponseRecoveryHook | `src/engine/hooks/impls/IncompleteResponseRecoveryHook.ts` | 불완전 응답 복구 | `recover()` |
| ThinkModeHook | `src/engine/hooks/impls/ThinkModeHook.ts` | think 모드 | `think()` |
| RunHistoryContextHook | `src/engine/hooks/impls/RunHistoryContextHook.ts` | 실행 이력 컨텍스트 | `inject()` |
| SecondBrainHooks | `src/engine/hooks/impls/SecondBrainHooks.ts` | Second Brain 훅 | `inject()` |
| TodoContinuationHook | `src/engine/hooks/impls/TodoContinuationHook.ts` | todo 연속 | `continue()` |

## 24. MCP (explan/10-mcp.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| McpManager | `src/engine/mcp/McpManager.ts` | MCP 매니저 | `start()`, `stop()` |
| McpClient | `src/engine/mcp/McpClient.ts` | MCP 클라이언트 | `call(tool, input)` |
| McpHttpTransport | `src/engine/mcp/McpHttpTransport.ts` | HTTP 전송 | `send()`, `recv()` |
| McpLifecycle | `src/engine/mcp/McpLifecycle.ts` | 라이프사이클 | `start()`, `stop()` |
| McpStdioTransport | `src/engine/mcp/McpStdioTransport.ts` | stdio 전송 | `send()`, `recv()` |
| McpBridgeTools | `src/engine/mcp/McpBridgeTools.ts` | 브리지 도구 | `bridge()` |
| BrowserExecutable | `src/engine/mcp/BrowserExecutable.ts` | 브라우저 실행파일 | `find()` |
| McpZoneGate | `src/engine/mcp/McpZoneGate.ts` | zone 게이트 | `gate()` |
| McpPackagedSidecar | `src/engine/mcp/McpPackagedSidecar.ts` | 패키지 사이드카 | `start()` |

## 25. Plugins (explan/11-plugins.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ManifestParser | `src/engine/plugins/ManifestParser.ts` | 매니페스트 파싱 | `parse()` |
| PluginLoader | `src/engine/plugins/PluginLoader.ts` | 플러그인 로드 | `load()` |
| PluginSandbox | `src/engine/plugins/PluginSandbox.ts` | 샌드박스 | `execute()` |
| PluginTools | `src/engine/plugins/PluginTools.ts` | 플러그인 도구 | `execute()` |

## 26. Engine Other (explan/12-engine-other.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| types | `src/engine/agents/types.ts` | 에이전트 타입 | TypeScript types |
| AgentCatalog | `src/engine/agents/AgentCatalog.ts` | 에이전트 카탈로그 | `list()` |
| MemoryRecorder | `src/engine/memory/MemoryRecorder.ts` | 메모리 기록 | `record()` |
| SafeFetch | `src/engine/net/SafeFetch.ts` | 안전한 fetch | `fetch(url)` |
| workspaceFootprint | `src/engine/runtime/workspaceFootprint.ts` | 작업공간 footprint | `measure()` |

## 27. UI Core (explan/13-ui-core.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| SidebarChatProvider | `src/ui/SidebarChatProvider.ts` | 사이드바 채팅 | `provide()` |
| VsCodeConfigWriter | `src/ui/VsCodeConfigWriter.ts` | VS Code 설정 쓰기 | `write()` |
| AutoModeWarning | `src/ui/AutoModeWarning.ts` | auto 모드 경고 | `warn()` |
| ConfigWriteScope | `src/ui/ConfigWriteScope.ts` | 설정 쓰기 범위 | `scope()` |
| OptionalUiFeatureStatus | `src/ui/OptionalUiFeatureStatus.ts` | 선택 UI 기능 상태 | `status()` |
| newChat | `src/ui/commands/newChat.ts` | 새 채팅 | `execute()` |
| exportChat | `src/ui/commands/exportChat.ts` | 채팅 내보내기 | `execute()` |
| explainSelection | `src/ui/commands/explainSelection.ts` | 선택 설명 | `execute()` |
| focusChat | `src/ui/commands/focusChat.ts` | 채팅 포커스 | `execute()` |
| profilePicker | `src/ui/quickpicks/profilePicker.ts` | 프로필 선택 | `pick()` |
| modelPicker | `src/ui/quickpicks/modelPicker.ts` | 모델 선택 | `pick()` |
| modePicker | `src/ui/quickpicks/modePicker.ts` | 모드 선택 | `pick()` |
| paramTuner | `src/ui/quickpicks/paramTuner.ts` | 파라미터 튜너 | `tune()` |
| integrationRoadmap | `src/ui/quickpicks/integrationRoadmap.ts` | 통합 로드맵 | `show()` |
| locale | `src/ui/quickpicks/locale.ts` | 로케일 | `pick()` |
| SlashCommandRegistry | `src/ui/slashCommands/SlashCommandRegistry.ts` | 슬래시 명령 레지스트리 | `register()`, `execute()` |

## 28. Webview (explan/14-ui-webview.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| types | `src/ui/webview/types.ts` | 웹뷰 타입 | TypeScript types |
| WebviewHtml | `src/ui/webview/WebviewHtml.ts` | 웹뷰 HTML | `render()` |
| index.html | `src/ui/webview/index.html` | 웹뷰 HTML | — |
| main.css | `src/ui/webview/main.css` | 웹뷰 CSS | — |
| main.js | `src/ui/webview/main.js` | 웹뷰 JS(2,589줄) | — |
| messaging.js | `src/ui/webview/messaging.js` | IPC 메시징 | `postMessage()` |
| formatter.js | `src/ui/webview/formatter.js` | 포맷터 | `format()` |

## 29. Features/Integrations (explan/15-features-integrations.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| ClaudeCompatDetector | `src/features/ClaudeCompatDetector.ts` | Claude 호환 탐지 | `detect()` |
| ClaudeAgentLoader | `src/features/ClaudeAgentLoader.ts` | Claude 에이전트 로드 | `load()` |
| SkillMcpManager | `src/features/SkillMcpManager.ts` | 스킬 MCP 매니저 | `start()`, `stop()` |
| OmoDetector | `src/features/OmoDetector.ts` | OMO 탐지 | `detect()` |
| OmoMigrationPreview | `src/features/OmoMigrationPreview.ts` | OMO 마이그레이션 | `preview()` |
| SecondBrain | `src/context/SecondBrain.ts` | Second Brain | `query()` |
| SkillLoader | `src/skills/SkillLoader.ts` | 스킬 로드 | `load()` |
| RuntimeSkillCatalog | `src/skills/RuntimeSkillCatalog.ts` | 런타임 스킬 카탈로그 | `list()` |
| GstackLoader | `src/skills/GstackLoader.ts` | Gstack 로드 | `load()` |
| SkillIndex | `src/skills/SkillIndex.ts` | 스킬 인덱스 | `search()` |
| DuckDuckGoClient | `src/integrations/DuckDuckGoClient.ts` | DuckDuckGo | `search()` |
| GoogleCalendarClient | `src/integrations/GoogleCalendarClient.ts` | Google Calendar | `listEvents()` |
| TelegramBotBridge | `src/integrations/TelegramBotBridge.ts` | Telegram 봇 | `send()` |
| TelegramBotStatus | `src/integrations/TelegramBotStatus.ts` | Telegram 상태 | `status()` |
| AgentUniversityBridge | `src/integrations/AgentUniversityBridge.ts` | Agent University | `status()` |
| IntegrationRoadmap | `src/integrations/IntegrationRoadmap.ts` | 통합 로드맵 | `show()` |
| FirecrawlClient | `src/integrations/FirecrawlClient.ts` | Firecrawl | `crawl()` |
| CalendarStatus | `src/integrations/CalendarStatus.ts` | 캘린더 상태 | `status()` |
| OptionalFeatureStatus | `src/integrations/OptionalFeatureStatus.ts` | 선택 기능 상태 | `status()` |
| OAuthFlow | `src/auth/OAuthFlow.ts` | OAuth 플로우 | `start()` |
| OAuthStatus | `src/auth/OAuthStatus.ts` | OAuth 상태 | `status()` |
| TokenStore | `src/auth/TokenStore.ts` | 토큰 저장 | `save()`, `load()` |
| GrpcHeadlessServer | `src/grpc/GrpcHeadlessServer.ts` | gRPC 헤드리스 서버 | `start()` |
| i18n | `src/i18n/index.ts`, `en.ts`, `ko.ts`, `runtimeMessages.ts` | 다국어 | `localize()` |
| OtelWrapper | `src/telemetry/otel/OtelWrapper.ts` | OpenTelemetry | `wrap()` |
| vscode-shim | `src/types/vscode-shim.d.ts` | VS Code shim | TypeScript types |
| node-shim | `src/types/node-shim.d.ts` | Node shim | TypeScript types |

## 30. Tests (explan/16-tests.md)

60개 테스트 파일. 주요 영역:
- provider (error, fetch, streaming)
- runtime (execution-journal, run-lease, run-admission, phase-boundary)
- tools (visibility-policy, toolCallBridge)
- config (settings-portability)
- mcp, plugin-safety
- plan (plan117, plan118, plan118b, plan128, plan129)
- session-history, memory, completion-verifier
- context-window-registry, smart-router
- skills, state-migration, workflow-card
- coverage-ledger, pending-gate, failure-kind
- drive-recovery-ledger, adaptive-window-wiring
- fact-lifecycle, mutation-revision-producer
- command-environment, plan89-nongit-merge-windows

## 31. Scripts (explan/17-scripts.md)

| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| sync-version | `scripts/sync-version.mjs` | 버전 동기화 | `node sync-version.mjs` |
| copy-webview | `scripts/copy-webview.mjs` | 웹뷰 복사 | `node copy-webview.mjs` |
| verify-plan | `scripts/verify-plan.mjs` | 플랜 검증 | `node verify-plan.mjs` |
| verify-runtime-matrix | `scripts/verify-runtime-matrix.mjs` | 런타임 매트릭스 | `node verify-runtime-matrix.mjs` |
| verify-production-imports | `scripts/verify-production-imports.mjs` | 프로덕션 import 검증 | `node verify-production-imports.mjs` |
| build-vsix | `scripts/build-vsix.mjs` | VSIX 빌드 | `node build-vsix.mjs` |
| build-vsix-win | `scripts/build-vsix-win.mjs` | VSIX Windows 빌드 | `node build-vsix-win.mjs` |
| cli-provider-smoke | `scripts/cli-provider-smoke.mjs` | CLI 프로바이더 스모크 | `node cli-provider-smoke.mjs` |
| cli-steering-integration | `scripts/cli-steering-integration.mjs` | CLI 조향 통합 | `node cli-steering-integration.mjs` |
| termux-smoke | `scripts/termux-smoke.mjs` | Termux 스모크 | `node termux-smoke.mjs` |
| md-to-html | `scripts/md-to-html.mjs` | MD→HTML | `node md-to-html.mjs` |
| verify-floating-promises | `scripts/verify-floating-promises.mjs` | floating promise 검증 | `node verify-floating-promises.mjs` |
| vsix-activation-probe | `scripts/vsix-activation-probe.cjs` | VSIX 활성화 탐지 | `node vsix-activation-probe.cjs` |
| run-vsix-activation | `scripts/run-vsix-activation.mjs` | VSIX 활성화 실행 | `node run-vsix-activation.mjs` |

## 32. Desktop (explan/18~36)

### 18-desktop-b11-cw019-lsp-p2.md
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Native terminal (B-11) | `desktop/src/main/TerminalService.ts` | 네이티브 터미널 |
| Local scheduler (CW-019) | `desktop/src/main/` | 로컬 스케줄러 |
| Standalone LSP | `desktop/src/main/` | 스탠드얼론 LSP |
| P2 UX | `desktop/src/renderer/` | P2 UX |

### 18-docs-and-state.md
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Plan/ | `Plan/` | 구현 계획 문서 |
| Debug/ | `Debug/` | 버그 리포트 아카이브 |
| .connect-code/ | `.connect-code/` | 런타임 상태 폴더 |
| Skill/SKILL.md | `Skill/SKILL.md` | 스킬 문서 |
| Import/ | `Import/` | 참조용 외부 코드 |
| memory.md | `memory.md` | 장기 작업 기록 |
| Report/ | `Report/` | 감사/리뷰 리포트 |
| assets/ | `assets/` | 확장 아이콘 |
| menual/ | `menual/` | 수동 문서 |

### 19-desktop-gui.md
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Workspace trust | `desktop/src/main/` | 작업공간 신뢰 |
| Code 탭 | `desktop/src/renderer/tabs/code/` | 코드 탭 |
| Home 탭 | `desktop/src/renderer/tabs/home/` | 홈 탭 |
| Cowork 도메인 | `desktop/src/renderer/tabs/cowork/` | Cowork(프로젝트→태스크→아티팩트) |
| Asset preview/export | `desktop/src/renderer/` | 자산 미리보기/내보내기 |
| autopilot 대시보드 | `desktop/src/renderer/` | autopilot 대시보드 |
| 운영 기능 | `desktop/src/main/` | safe mode, 지원 번들, 업데이트 |
| Code multi-edit | `desktop/src/renderer/` | apply/discard |
| layoutPreset | `desktop/src/renderer/` | 화면 배치 프리셋 |
| showCoworkTab | `desktop/src/renderer/` | Cowork 표시 전환 |

### 20~22 (QA, hardening, stability)
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| 격리 실행본 GUI QA | `desktop/test/` | 격리 QA |
| Final hardening | `desktop/src/` | 최종 강화 |
| Runtime stability | `desktop/src/` | 런타임 안정성 |
| Plan 37 refinements | `desktop/src/` | 데스크톱 리파인먼트 |

### 23~28 (Cowork)
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Project/folder deletion | `desktop/src/` | 프로젝트/폴더 삭제 |
| Capability manifest | `desktop/src/` | 능력 매니페스트 |
| File browser | `desktop/src/renderer/tabs/cowork/` | 파일 브라우저 |
| MCP office export | `desktop/src/` | MCP 오피스 내보내기 |
| Project recreation | `desktop/src/` | 프로젝트 재생성 |
| Composer lock | `desktop/src/agent/` | composer lock, job lifecycle |
| In-process office export | `desktop/src/` | PPTX/XLSX 내보내기 |

### 29~31 (MCP/Capability)
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Capability manifest layer | `desktop/src/` | 능력 매니페스트 레이어 |
| MCP operation policy | `desktop/src/` | MCP 운영 정책 |
| MCP protocol/zones | `desktop/src/` | MCP 프로토콜, zone |
| Router lifecycle | `desktop/src/` | 라우터 라이프사이클 |
| Delegation | `desktop/src/` | 위임 |
| Wiring modules | `desktop/src/` | 모듈 배선 |

### 32~36 (Code/Verification)
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| Code central pane | `desktop/src/renderer/tabs/code/` | 코드 중앙 단일 창 |
| Packaged E2E | `desktop/test/e2e/` | 패키지 E2E 검증 |
| Installer lifecycle | `desktop/` | 설치 수명주기 |
| Workspace switch audit | `desktop/src/` | 작업공간 전환 감사 |
| Repeat verification | `desktop/test/` | 반복 실행 검증 |
| E2E teardown | `desktop/test/e2e/` | E2E teardown |

## 33. MCP/Tools (explan/37~41)

| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| MCP feature verification | `desktop/test/` | MCP 기능 검증 |
| Local MCP execution | `desktop/src/` | MCP 로컬 실행 |
| Reachability gates | `desktop/test/contract/` | 도달성 게이트 |
| Cowork UI wiring | `desktop/src/renderer/` | Cowork UI 배선 |
| Native builtin tools | `src/engine/tools/` | 네이티브 내장 도구 |
| ComfyUI Image sidecar | `desktop/src/` | ComfyUI 이미지 사이드카 |

## 34. E2E/Verification (explan/42~43)

| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| E2E failure classification | `desktop/test/e2e/` | E2E 실패 분류 |
| Full verification report | — | 전 계층 검증 보고서 |

## 35. Loops (explan/loops/)

### /autopilot (loops/autopilot.md)
| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| intake | `src/ui/slashCommands/SlashCommandRegistry.ts` | 목표 수신 | `stage1()` |
| ralplan | — | pre-plan 윈도우 | `stage2()` |
| execution | — | plan decompose + run | `stage3()` |
| ralph | — | 검증 goal(bounded) | `stage4()` |
| ultraqa | — | 품질 verifier | `stage5()` |
| report | — | 보고서 | `stage6()` |

### /goal, /ralph (loops/goal.md)
| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| goalHandler | `SlashCommandRegistry.ts:1232` | /goal 실행 | `goalHandler()` |
| ralphHandler | `SlashCommandRegistry.ts:1387` | /ralph 실행 | `ralphHandler()` |
| AmbiguityGate | `src/engine/runtime/AmbiguityGate.ts` | 모호성 게이트 | `applyAmbiguityGate()` |
| PendingGate | `src/engine/runtime/PendingGate.ts` | 대기 게이트 | `gate()` |
| GoalRuntime.iterate | `src/engine/runtime/GoalRuntime.ts:57-403` | 한 iteration | `iterate()` |
| GoalStore | `src/engine/runtime/GoalStore.ts` | goals.json | `save()`, `load()` |
| WorkflowStore | `src/engine/runtime/WorkflowStore.ts` | ralph 전용 | `save()`, `load()` |

### /plan-execute (loops/plan-execute.md)
| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| runPlanLoop | `SlashCommandRegistry.ts:4524` | 플랜 루프 드라이버 | `runPlanLoop()` |
| PlanOrchestrator.step | `src/engine/runtime/PlanOrchestrator.ts:188` | 오케스트레이터 | `step()` |
| PlanFirstGuard | `src/engine/runtime/PlanFirstGuard.ts` | 플랜 우선 게이트 | `guard()` |
| plan_decompose | — | LLM 분해 | `decompose(objective)` |
| PlanStore.create | `src/engine/runtime/PlanStore.ts` | 플랜 생성 | `create()` |

### /ultrawork (loops/ultrawork.md)
| 기능 | 원본 파일 | 기대 동작 | 인터페이스/입출력 |
|---|---|---|---|
| 매직 키워드 | — | 슬래시 없는 자연어 | `detect()` |
| 슬래시 명령 | `SlashCommandRegistry.ts` | /ultrawork, /ulw, /uw | `execute()` |
| Plan 생성(분할) | `MultiEditOrchestrator.ts` | 플랜 분할 | `split()` |
| 병렬 실행 | `ParallelAgentCoordinator.ts` | 병렬 sub-agent | `execute()` |
| 병합(Merge) | `MergeCoordinator.ts` | 병합 | `merge()` |

### Plan 131 auto-drive (loops/plan131-auto-drive.md)
| 기능 | 원본 파일 | 기대 동작 |
|---|---|---|
| auto-drive loop | — | 자동 구동 루프 |

---

## 요약

- **총 파일**: 69개
- **총 기능 항목**: 약 350+개
- **주요 영역**:
  - CLI/진입점: 12개
  - 설정: 15개
  - 프로바이더: 16개
  - Engine Runtime: 120+개
  - Tools: 40+개
  - Permissions: 6개
  - Hooks: 16개
  - MCP: 9개
  - Plugins: 4개
  - UI/Webview: 25개
  - Features/Integrations: 30+개
  - Tests: 60개 파일
  - Scripts: 14개
  - Desktop: 50+개
  - Loops: 20+개

이 인벤토리는 phase-2(갭 분석)의 기준 문서로 사용된다.
