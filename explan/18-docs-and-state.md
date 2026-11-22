# 18. Docs and State — 문서/런타임 상태 폴더

코드가 아닌 문서/상태 저장소 성격의 폴더들을 가볍게 정리한다. `Plan/`을 제외한 나머지는 폴더당 한 문단 수준으로만 설명한다.

---

## Plan/ — 구현 계획 문서 (개수는 `npm run plan:verify` 요약줄에서 확인)

`Plan/00-README.md`가 전체 인덱스이자 상태표 역할을 한다. 상단에 현재 baseline 버전과 진행 중인 최상위 작업을 한 줄 요약으로 적어두고, "Integrated Implementation Order" 아래를 Phase 1(Base Architecture)부터 Phase 7(Additional Completed Gates)까지 묶어 각 번호 문서를 `| Order | Status | Document | Current code anchor |` 4열 표로 관리한다. `Status`는 대부분 `done`이며 드물게 `active`(예: 99-verification-matrix)로 표시된다. 표 아래에는 날짜가 붙은 "Plan NNN.x follow-up/analysis" 절이 이어져, 표에 없는 후속 조사·부분 구현 상태를 시간순으로 덧붙인다. `scripts/verify-plan.mjs`가 이 인덱스와 번호 문서들 사이의 링크 무결성, H1 유일성, legacy provider 미승격 등을 기계적으로 검증한다.

파일명 기준 한 줄 카탈로그(내용을 깊이 읽지 않고 파일명에서 유추한 주제):

| 번호 | 파일명(발췌) | 주제(파일명 기반) |
| --- | --- | --- |
| 00 | README.md | 인덱스/상태표 |
| 01 | provider-abstraction | provider 추상화 |
| 02 | config-schema | 설정 스키마 |
| 03 | runtime-core | 런타임 코어 |
| 04 | cli-vsix-dual | CLI/VSIX 이중 진입점 |
| 05 | tool-system | 도구 시스템 |
| 06 | permission-system | 권한 시스템 |
| 07 | session-management | 세션 관리 |
| 08 | slash-commands | 슬래시 명령 |
| 09 | goal-ralph-loop | Goal/Ralph 루프 |
| 10 | plan-execute | Plan 실행 |
| 11 | mcp-integration | MCP 통합 |
| 12 | plugin-system | 플러그인 시스템 |
| 13 | second-brain | Second Brain |
| 14 | parallel-agents | 병렬 에이전트 |
| 15 | extra-tools | 추가 도구 |
| 16 | optional-features | 선택적 기능(gRPC/OTel/OAuth 등) |
| 17 | vscode-extension-gui | VS Code 확장 GUI |
| 18 | cli-memory-and-mid-run-steering | CLI 메모리/실행 중 조향 |
| 19 | gstack-skill-suite | Gstack skill suite |
| 20 | skill-inject | skill 주입 |
| 21 | plan-first-enforcement | Plan First 강제 |
| 22 | read-file-enoent-soft-failure | read_file ENOENT 완만 실패 |
| 23 | v14-bug-fixes | v14 버그 수정 묶음 |
| 24 | bug-report-update-ledger | 버그 리포트 갱신 ledger |
| 25 | omo-source-inventory-and-gap-map | OMO 소스 인벤토리/갭 맵 |
| 26 | omo-license-porting-and-safety-policy | OMO 라이선스 포팅/안전 정책 |
| 27 | omo-config-and-model-routing | OMO 설정/모델 라우팅 |
| 28 | omo-hook-lifecycle-pipeline | OMO hook lifecycle 파이프라인 |
| 29 | omo-context-injection-rules-and-claude-files | OMO context 주입 규칙/Claude 파일 |
| 30 | omo-lsp-ast-grep-and-search-tools | OMO LSP/ast-grep/검색 도구 |
| 31 | omo-agent-catalog-and-background-delegation | OMO agent catalog/백그라운드 위임 |
| 32 | omo-skills-commands-and-claude-compat | OMO skills/commands/Claude 호환 |
| 33 | omo-mcp-skill-mcp-and-external-search | OMO MCP/skill MCP/외부 검색 |
| 34 | omo-session-recovery-continuation-and-truncation | OMO 세션 복구/연속/절단 |
| 35 | omo-cli-doctor-install-and-migration | OMO CLI doctor/설치/마이그레이션 |
| 36 | hook-pipeline-impl | hook 파이프라인 구현 |
| 37 | context-injection-impl | context 주입 구현 |
| 38 | tool-output-hooks-impl | 도구 출력 hook 구현 |
| 39 | lsp-tools-impl | LSP 도구 구현 |
| 40 | ast-grep-impl | ast-grep 구현 |
| 41 | agent-catalog-impl | agent catalog 구현 |
| 42 | background-delegation-impl | 백그라운드 위임 구현 |
| 43 | session-recovery-impl | 세션 복구 구현 |
| 44 | claude-compat-loaders-impl | Claude 호환 로더 구현 |
| 45 | skill-mcp-impl | skill MCP 구현 |
| 46 | doctor-migration-impl | doctor/migration 구현 |
| 47 | think-mode-impl | think mode 구현 |
| 48 | multi-edit-mode-impl | multi-edit mode 구현 |
| 49 | ai-run-undo-redo-impl | AI run undo/redo 구현 |
| 50 | omo-verification-and-rollout | OMO 검증/롤아웃 |
| 51 | omc-feature-adoption | OMC 기능 도입 |
| 52 | run-mode-autonomous-permission | run mode 자율 권한 |
| 53 | omc-workflow-modes-state-and-evidence | OMC workflow 모드/상태/증거 |
| 54 | omc-skills-agents-and-keywords | OMC skills/agents/keywords |
| 55 | omc-memory-hud-hooks-and-runtime-tools | OMC memory/HUD/hooks/런타임 도구 |
| 56 | omc-setup-doctor-advisors-notifications-and-benchmarks | OMC setup/doctor/advisor/알림/벤치마크 |
| 57 | hermes-execution-log-and-continuity | Hermes 실행로그/연속성 |
| 58 | agents-gap-report-and-followups | AGENTS.md 대조 갭 리포트/후속 |
| 59 | vsix-workflow-card-realtime-and-ui | VSIX workflow card 실시간 UI |
| 60 | context-continuity-and-brain-summary | context 연속성/brain 요약 |
| 61 | multi-edit-merge-scheduler-and-review-state | multi-edit 머지 스케줄러/review 상태 |
| 62 | context-window-gauge-and-ui | context window 게이지 UI |
| 63 | second-brain-raw-wiki-vector | Second Brain raw/wiki/vector 재설계 |
| 64 | autopilot-nongit-windows-robustness | autopilot 비-git/Windows 견고화 |
| 65 | autopilot-emptyhead-and-log-consolidation | autopilot empty-head/로그 통합 |
| 66 | autopilot-stale-plan-and-overflow-detection | autopilot 낡은 plan/overflow 감지 |
| 67 | per-profile-context-window | 프로파일별 context window |
| 68 | autopilot-narration-no-op-phases | autopilot narration no-op phase |
| 69 | second-brain-orchestration-feedback-loop | Second Brain 오케스트레이션 피드백 루프 |
| 70 | brain-cleanup-on-compact | `/compact` 시 brain 정리 |
| 71 | agent-mid-sequence-stop-audit | agent 중간 시퀀스 정지 감사 |
| 72 | orchestrator-empty-response-and-brain-wikify-fixes | orchestrator empty response/brain wikify 수정 |
| 73 | plan-graph-dangling-dependson-sanitize | plan graph dangling dependsOn 정리 |
| 74 | local-llm-small-phase-and-doc-objective | 로컬 LLM 소형 phase/doc objective |
| 75 | tool-success-then-empty-response-completion | 도구성공 후 empty_response 완료 처리 |
| 76 | tool-args-malformed-json-salvage | 도구 인자 malformed JSON salvage |
| 77 | bash-and-chain-empty-phase-exit-hint | bash `&&` 체인 empty phase 종료 힌트 |
| 78 | module-not-found-hint | 모듈 not found 힌트 |
| 79 | and-chain-loop-guard | `&&` 체인 loop 가드 |
| 80 | completion-verification-gate | 완료 검증 게이트 |
| 81 | plan-ambiguity-clarification-gate | plan 모호성 명확화 게이트 |
| 82 | default-mcp-playwright-filesystem | 기본 MCP Playwright/Filesystem |
| 83 | loop-workflow-stall-visibility-and-resume-guards | loop workflow 정지 가시성/resume 가드 |
| 84 | bash-quoted-newline-and-timeout-visibility | bash 인용부호/개행/timeout 가시성 |
| 85 | second-brain-capture-and-wikify-pipeline-fix | Second Brain 캡처/wikify 파이프라인 수정 |
| 86 | composite-objective-doc-fastpath-and-stale-activity-label | composite objective doc fastpath/stale activity 라벨 |
| 87 | template-objective-bloat-and-decompose-phases-nudge | 템플릿 objective 비대/decompose phase nudge |
| 88 | autopilot-preruntime-wait-elimination | autopilot pre-runtime 대기 제거 |
| 89 | nongit-agent-merge-and-windows-shell-quoting | 비-git agent 머지/Windows shell quoting |
| 90 | second-brain-okf-obsidian-openkb-redesign | Second Brain OKF/Obsidian/OpenKB 재설계 |
| 91 | tool-call-bridge-and-windows-shell-quoting-fixes | tool call bridge/Windows shell quoting 수정 |
| 92 | autopilot-doc-misclassification-and-test-feedback-loop | autopilot 문서 오분류/테스트 피드백 루프 |
| 93 | mandatory-root-gitignore-for-connect-code-runtime-dir | `.connect-code` 런타임 폴더 필수 gitignore |
| 94 | plan-first-default-path-move-to-connect-code | Plan First 기본 경로 이동 |
| 95 | autopilot-iteration-config-and-bash-permission-model | autopilot iteration 설정/bash 권한 모델 |
| 96 | session-history-picker-modal | 세션 히스토리 picker 모달 |
| 97 | settings-export-import | 설정 export/import |
| 98 | tool-shell-environment-and-no-block-permission-model | 도구 shell 환경/no-block 권한 모델 |
| 99 | autonomous-deep-interview-clarification | 자율 deep interview 명확화 |
| 99 | verification-matrix | 검증 매트릭스 (번호 99 중복 사용) |
| 100 | autopilot-stall-root-causes | autopilot 정지 근본원인 |
| 101 | autopilot-false-execution-and-silent-keyword | autopilot 거짓 실행/silent keyword |
| 102 | review-followup-exit-code-and-reentrancy-fixes | review followup exit code/재진입 수정 |
| 103 | stall-fix-keyword-copy-permission-ux | 정지 수정 키워드/복사/권한 UX |
| 104 | harness-operation-hardening | harness 운영 견고화 |
| 105 | second-brain-capture-and-contamination-fix | Second Brain 캡처/오염 수정 |
| 106 | plan-implementation-audit-and-runtime-verification | plan 구현 감사/런타임 검증 |
| 107 | active-stall-no-execution-root-cause-and-fixes | active stall 무실행 근본원인/수정 |
| 108 | second-brain-save-cleanup-inject-audit | Second Brain 저장/정리/주입 감사 |
| 109 | bash-zombie-process-and-latency-root-cause | bash 좀비 프로세스/지연 근본원인 |
| 110 | second-brain-wiki-compile-execution-audit | Second Brain wiki 컴파일 실행 감사 |
| 111 | plan-109-110-implementation-roadmap | Plan 109/110 구현 로드맵 |
| 112 | question-card-free-text-input-and-inferred-answer | question card 자유입력/추론 답변 |
| 113 | local-llm-idle-abort-cycle-and-silent-wait | 로컬 LLM idle abort 순환/무언 대기 |
| 114 | autopilot-ralplan-window-token-burn | autopilot ralplan 윈도우 토큰 소모 |
| 115 | memory-md-run-log-linkage-and-recall | memory.md 실행로그 연계/회상 |
| 116 | subagent-liveness-heartbeat-and-infinite-wait | subagent liveness heartbeat/무한대기 |
| 117 | runtime-liveness-timeout-and-tool-execution-audit | 런타임 liveness/timeout/도구실행 감사 |
| 118 | autonomous-workflow-resume-task-link-and-loop-audit | 자율 workflow resume/task link/loop 감사 |
| 119 | plan-decompose-active-loop-stall-audit | plan_decompose active loop stall 감사 |
| 120 | semantic-context-compaction-and-continuity | semantic context 압축/연속성 |
| 121 | context-compaction-concurrency-hardening | context 압축 동시성 하드닝 |
| 122 | tool-call-autopilot-active-run-audit | tool call/autopilot active run 감사 |
| 123 | plan120-122-runtime-safety-code-review | Plan 120~122 런타임 안전 코드리뷰 |
| 124 | plan-execute-goal-user-gate-stall-audit | plan-execute/goal 사용자 게이트 정지 감사 |
| 125 | plan-execute-next-task-stall-root-cause | plan-execute 다음 task 정지 근본원인 |
| 126 | autopilot-phase2-tool-error-stall-root-cause | autopilot phase2 tool_error 정지 근본원인 |
| 127 | plan-execute-false-complete-guard-gaps | plan-execute 거짓 완료 가드 공백 |
| 128 | operation-mode-switch-silently-ignored | 모드 전환이 조용히 무시되는 버그 |
| 129 | fix-verify-loop-fingerprint-evasion | fix-verify 루프 fingerprint 회피 |
| — | multi-edit-orchestration-merge-modes | multi-edit 오케스트레이션 머지 모드(번호 없음) |
| — | sequence-stability-code-review-report-2026-06-27 | 시퀀스 안정성 코드리뷰 리포트(번호 없음, 날짜 기반) |

전체적으로 001~070번대는 기능 구현 계획(대부분 `done`), 071번 이후는 실사용 로그를 바탕으로 한 근본원인 감사/버그 수정 리포트 성격이 강하며, 100번대부터는 autopilot/plan-execute/goal 자율 실행 루프의 정지·오분류·false-complete 계열 결함을 순차적으로 파고드는 흐름(117→118→119→…→129)으로 이어진다.

---

## Debug/ — 버그 리포트 아카이브

`BUG_REPORT.md`, `bug_report_summary.md`, `bug_report_v1.md`부터 `bug_report_v44.md`까지 버전별 버그 리포트와 `next_plan.md`를 모아둔 폴더다. 과거 세션에서 발견된 문제를 시간순으로 누적 기록한 아카이브 성격이며, 현재는 `Plan/`의 번호별 계획 문서가 이 역할을 이어받아 최신 감사/수정 이력을 담당한다.

---

## .connect-code/ — 런타임 상태 폴더

VS Code 확장과 CLI가 공유하는 실행 시점 상태 저장소다. 최상위에 `agents.json`(병렬 에이전트/작업), `execution-journal.json`(plan/goal 실행 저널), `goals.json`, `multi-edit.json`, `plan-graph-checkpoints.json`, `plans.json`, `trust.json`(권한 신뢰 저장소) 같은 JSON 상태 파일과 `*.run-lease.json`(active-run lease 마커) 파일들이 있고, 하위에 `sessions/`(세션 기록), `logs/`(날짜별 `exec-YYYY-MM-DD.jsonl` 실행 로그 + `evidence/`), `omc/`(OMC 알림 로그·workflow 상태·evidence), `undo/`(체크포인트 + blob 저장소), `worktrees/`(병렬 에이전트용 git worktree)가 있다. AGENTS.md에 따라 `logs/`는 gitignore 대상이며, 세션/실행 내역이라는 사용자 데이터 성격이 있어 이 문서에서는 구조만 설명하고 내용은 열람·인용하지 않는다.

---

## Skill/SKILL.md

이 저장소에 존재하는 `Skill/SKILL.md`는 `systematic-debugging`이라는 이름의 skill 문서로, "버그/테스트 실패/예상치 못한 동작을 마주쳤을 때 수정안을 제시하기 전에 사용" 하도록 정의돼 있다. 내용은 4단계 절차(① 근본원인 조사 — 에러 메시지 정독, 재현, 최근 변경 확인, 다계층 시스템 증거 수집, 데이터 흐름 역추적 / ② 패턴 분석 — 동작하는 예시와 비교, 차이점 식별 / ③ 가설과 검증 — 단일 가설을 세우고 최소 변경으로 검증 / ④ 구현 — 실패 재현 테스트 작성 후 근본원인만 수정)로 구성된 디버깅 방법론이며, "근본원인 조사 없이는 수정 금지"라는 원칙과 3회 이상 수정이 실패하면 아키텍처 자체를 의심하라는 가이드, 흔한 변명(rationalization) 목록, 관련 서브 기법(`root-cause-tracing.md` 등) 참조를 포함한다. `code-map.md`는 이 위치를 "Gstack skill 문서"로 소개하지만, 실제 파일 내용은 프로젝트 전용 Gstack 문서가 아니라 범용 디버깅 프로세스 skill이다.

---

## Import/ — 참조용 외부 코드

`Import/PLAN_HERMES/` 하나만 존재하는, 구현 시 참고하는 외부 프로그램/설계 자료 폴더다. AGENTS.md 10.3에 따라 CLI harness 관련 구현 시 이 폴더의 프로그램을 참조 대상으로 삼으며, 직접 빌드/실행 대상은 아니다.

---

## memory.md — 장기 작업 기록/재개용 압축 메모리

한국어로 작성된 "압축 작업 기록" 문서로, 파일 상단에 최종 갱신일과 사용자 고정 지시(버전 갱신 규칙, VSIX/Second Brain/Business Agent 등 기능 동결 정책 같은 반복 규칙)를 적어두고, 이어서 "현재 실제 상태"(버전 일치 여부), "최신 검증 결과"(typecheck/test/plan:verify 통과 여부), 버전별 "최근 구현" 변경 로그, "주요 구현 완료 범위", "주요 파일" 목록, "Plan 대비 남은 주요 구현 후보", "다음 작업 권장 순서", "검증 명령 메모" 순으로 구성된다. 파일 끝에는 `<!-- BEGIN AUTO LOG -->`/`<!-- BEGIN ROLLUP -->` 마커로 구분되는 자동 추가 섹션이 있어, 각 실행(run)의 프로필/모드/프롬프트/정지 사유/도구 사용 통계/결과 요약을 날짜별로 자동 기록하고 오래된 항목은 롤업(요약 압축)한다. 이 파일은 세션이 바뀌어도 이전 작업 맥락을 빠르게 복원하기 위한 목적이며, 실행 프롬프트/결과 원문이 그대로 남아 있어 민감할 수 있으므로 이 문서에서는 구조만 설명하고 구체적 로그 내용은 인용하지 않는다.

---

## Report/ — 감사/리뷰 리포트 저장소

정식 감사·리뷰 산출물을 모아두는 폴더다. 현재 다음 1개 파일이 있다.

- `dead-code-settings-audit-2026-07-21.md` — 2026-07-21 기준 정적 프로덕션-import 분석으로 데드코드 후보와 미사용 설정 키를 감사한 리포트(§8.2/§8.3 등 세부 항목과 §9 재검증 절차 포함, `code-map.md`의 2026-07-21 체크포인트가 이 리포트를 근거로 실제 제거 작업을 반영).

---

## assets/ — 확장 아이콘 자산

`icon.png`, `icon.svg` — VS Code 확장 마켓플레이스/사이드바에 표시되는 아이콘 원본 자산을 담는 폴더다(별도로 `media/icon.svg`에도 유사한 아이콘 자산이 있다).

---

## menual/ — 수동 문서/구조 시각화 자료

`index.html`(코드맵을 시각화한 대용량 정적 HTML, `code-map.md`가 언급하는 `project-structure.html` 계열 산출물)과 과거 빌드된 `connect-code-7.6.2.vsix` 산출물 하나가 들어 있다. 자동 생성 파이프라인에 포함되지 않는, 사람이 참고용으로 직접 놓아둔 수동 자료 폴더다.
