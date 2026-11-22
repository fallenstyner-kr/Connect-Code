# `src/engine/runtime/` 개요

`src/engine/runtime/`은 CONNECT Code에서 가장 큰 디렉터리로, 실제로 78개 파일이 있습니다(저장소 루트 `code-map.md`가 나열한 것보다 훨씬 많습니다 — Plan 파일 링크·워크플로 저장소·second brain 관련 파일 다수가 code-map.md에는 빠져 있었습니다). 그래서 하나의 문서 대신 아래 6개 문서로 나눠 정리했습니다(07 은 이 폴더 밖 `src/engine/contextStore/` — 런타임이 압축 전후로 부르는 원장이라 여기에 둡니다). 이 폴더의 파일들은 VSIX와 CLI가 공유하는 단일 런타임(Design Rule 4)의 핵심부입니다.

| 문서 | 다루는 파일 그룹 | 핵심 질문 |
| --- | --- | --- |
| [01-conversation-core.md](01-conversation-core.md) | `ConversationRuntime`, `RuntimeController`, `RuntimeContinuation`, `Session`, `SessionMutationCoordinator`, `RunLeaseSidecar`, `RunAdmissionCoordinator`, `PromptQueue`, cancellation registry들, undo/execution journal (19개) | 한 번의 대화 턴이 어떻게 도구 호출 루프를 도는가? 동시에 여러 run이 세션을 건드리지 못하게 무엇이 막는가? |
| [02-context-compaction.md](02-context-compaction.md) | `ContextPreflight`, `ContextBudgetPlanner`, `ContextWindowRegistry`, `ContextCompactor`, `ContinuityCapsule`, `CoverageLedger`, `AutoCompact`, `UsageLedger`, `TokenCalibration`, `TokenCalibrationStore`, `CompactionAnchor` 등 (13개) | 컨텍스트가 꽉 차면 무엇을 남기고 무엇을 버리는가? run-start/mid-run/idle/overflow/수동 5~6개 경로가 왜 하나의 함수로 수렴하는가? |
| [03-plan-goal.md](03-plan-goal.md) | `PlanOrchestrator`, `PlanGraph*`(4개), `PlanStore`, `PlanFirstGuard`, `GoalRuntime`, `GoalStore`, `PendingGate`, `AmbiguityGate`, `WorkflowStore` (14개) | `/plan-execute`와 `/goal`이 각각 어떤 자료구조와 반복 조건으로 동작하는가? |
| [04-multiedit-parallel.md](04-multiedit-parallel.md) | `MultiEditOrchestrator`, `ParallelAgentCoordinator`(실제로는 `ParallelAgentTaskStore` export), `SubagentRunner`, `WorktreeManager`, `MergeCoordinator` 등 (12개) | `/ultrawork`가 어떻게 여러 파일을 병렬 sub-agent에게 나눠주고 다시 합치는가? |
| [05-recovery-reliability.md](05-recovery-reliability.md) | `FailureKind`, `RetryPolicy`, `RecoveryLedger`(phase 단위) vs `DriveRecoveryLedger`(run 단위), `CompletionVerifier`, `SemanticVerifier` (8개) | 실패는 언제 재시도되고 언제 포기하는가? "완료"라고 보고하기 전에 무엇을 실제로 검증하는가(과거 false-COMPLETE 버그 방지)? |
| [06-second-brain-omc.md](06-second-brain-omc.md) | `OkfVaultStore`→`BrainEmbedder`/`BrainGraph`→`OpenKbCompiler`→`VaultIndexRetriever` 파이프라인, `NotepadStore`/`ProjectMemoryStore`/`SharedMemoryStore`(메모리 저장소 3종), OMC 카탈로그들 (17개) | Second Brain(기본 비활성)이 raw 캡처부터 wiki 컴파일까지 어떤 단계를 거치는가? 3개의 메모리 저장소는 각각 무엇이 다른가? |
| [07-context-store.md](07-context-store.md) | `src/engine/contextStore/`(Plan 168 — `SqliteDriver`, `ContextStore`, `MessageLedger`, `ContentBlobStore`, `LedgerRedaction`, `ContextStoreHost`, `ContextStoreDoctor` 등 12개)와 런타임 배선 | 압축이 버린 원본 메시지는 어디에 어떻게 남는가(라이브러리 기본 꺼짐, 1.7.3 설치 기본값 켜짐)? 저장소를 쓸 수 없을 때 대화는 어떻게 계속되는가? |
| [08-tool-output-gate.md](08-tool-output-gate.md) | Plan 169 — `ToolOutputGate` · `ArtifactSink` · 선택기 | 큰 도구 출력은 무엇을 증거로 남기고 원본은 어디에 두는가? |
| [12-plan166-completion.md](12-plan166-completion.md) · [13-gap-closure.md](13-gap-closure.md) | Plan 166 이후 보완(2026-10-25 · 26) | 최초 구현 뒤 무엇을 보완했는가? |
| [14-ponytail-addon.md](14-ponytail-addon.md) · [15-windows-worker-release-readiness.md](15-windows-worker-release-readiness.md) | Plan 174~176 | Ponytail 호환 계층과 Windows worker 는 어떻게 동작하는가? |
| [09-context-index-search.md](09-context-index-search.md) | Plan 170 — `Chunker` · `FtsQueryBuilder` · `ContextIndexer` · `FolderIndexer` · `ContextSearch` · `ContextRestore` · `contextStoreTools` | 버린 것처럼 보이는 원본을 모델이 어떻게 다시 찾는가? 검색 · 복원은 어디까지(작업공간 · 세션 · 브랜치 · 예산) 보는가? |
| [11-context-store-operations.md](11-context-store-operations.md) | Plan 173 — `src/sidecars/context-store/server.ts` · `ContextMetrics` · `ContextStorePurge` · `ContextStore.openReadOnly` · `test/support/contextBench.ts` · `scripts/bench-context.mjs` · `scripts/verify-reference-names.mjs` | 저장소를 밖에서 어떻게 읽게 하는가(읽기 전용)? 효과를 무엇으로 재고(바이트 ≠ 토큰), 언제 지우며, 기본값은 어떤 증거로 바꾸는가? |
| [10-session-journal-resume.md](10-session-journal-resume.md) | Plan 171 · 170 §8.7 — `EventJournal` · `EventJournalRecorder` · `SessionStateReducer` · `ResumeSnapshotText` · `RuleExtractor` · `EventSignals` · `eventSchemas` · `TurnRecall` | 무엇이 대화의 "사실" 로 남는가(사용자 결정 · 규칙 · 오류와 해소)? 재개 · 압축 뒤 모델은 그 사실을 언제 · 어떤 바이트로 한 번 다시 받는가? |

## 관련 문서

- 이 6개 문서에서 다루는 `PlanOrchestrator`/`GoalRuntime`/`MultiEditOrchestrator`가 실제 slash 명령(`/plan-execute`, `/goal`, `/ultrawork`, `/autopilot`)에서 어떻게 호출되는지는 [../loops/](../loops/) 폴더의 파일 간 흐름 문서를 참고하세요.
- 이 디렉터리를 호출하는 상위 UI 계층은 [../13-ui-core.md](../13-ui-core.md)를 참고하세요.
