# Engine Runtime — 세션 이벤트 저널과 재개 스냅샷 (Plan 171, UCO P4) · 턴 경계 회상 (Plan 170 §8.7)

현재 보완 계약은 [Plan 166 이후 보완 구현](12-plan166-completion.md)을 함께 본다. 최근 N 하한, Desktop 실제 lease, 파일 변경/재읽기, 요청 수명 메모리, 선택적 strict echo cache, 대용량 디스크 스트리밍, 현재 계획 교차검증과 VS Code 결과 보기를 다룬다.

대화에서 일어난 **사실**(사용자 지시 · 결정 · 실패와 해소 · 바뀐 파일 · 미결 승인)을 원장(Plan 168)과 별도의 이벤트 저널에 남기고,
그 저널을 결정적으로 줄인 **상태**를 재개 · 압축 직후에 모델에게 한 번 보여 준다. 모델이 검색 도구를 스스로 부르지 않아도 압축으로
잃은 핵심 사실이 다시 들어간다.

- **켜는 법:** `contextStore.enabled` 와 `contextStore.journal.enabled` 둘 다(라이브러리 기본은 둘 다 꺼짐, 1.7.3 설치 기본값은 둘 다 켜짐. 저널 키는 작업공간 설정으로 정할 수 없다).
  꺼져 있으면 저널 · 스냅샷 · 회상이 없고 요청 본문 · 세션 파일이 수정 전과 바이트 동일하다(V-18, HEAD 골든 비교).
- **회상(§8.7)** 은 따로 `contextStore.recall.onTurn`(기본 꺼짐) — 저널이 없어도 메시지 원천으로 동작한다.

**2026-10-29 `session_events` 보존 상한**: `SESSION_EVENTS_KEPT` = 20,000/브랜치. 넘으면 체크포인트 때 P3(생명주기 · 감사) 가운데 가장 오래된 것부터 한 번에 `SESSION_EVENTS_PRUNE_BATCH`(5,000)까지 지운다(`pruneEvents`). P1 · P2 는 지우지 않는다. 유효한 체크포인트가 없으면 지우지 않는다(이벤트가 유일한 상태 원천). 체크포인트 없는 후손 브랜치가 계보로 읽는 이벤트(사슬 컷오프 이하)는 남긴다. P3 는 색인하지 않으므로 청크 정리가 없다.

## 파일

| 파일 | 순수? | 역할 |
| --- | --- | --- |
| `src/engine/contextStore/eventSchemas.ts` | 예 | §4.1 표 `SESSION_EVENT_TYPES`(P1 사용자 · 승인 · 테스트 · 작업, P2 오류 · 파일 · git · 위임 · 압축, P3 읽기 · 도구 시작/완료 · 환경 · run 경계 · 체크포인트) · 허용 actor · 타입별 가드 `validateEventShape` · `eventSummary` |
| `src/engine/contextStore/RuleExtractor.ts` | 예 | `extractRules(text)` — 문장 나누기(코드 펜스 제외) · 부정/금지/필수 패턴 · 원문 · span · 정규화 해시 |
| `src/engine/contextStore/EventSignals.ts` | 예 | `bashSignal` · `commandKey`(`cmd:`) · `toolKey`(`tool:`) · `testSignature` · `compileSignature` · `gitStateChange` · `isEnvInstallCommand` |
| `src/engine/contextStore/SessionStateReducer.ts` | 예 | `applySessionEvent` · `reduceSessionEvents` · `canonicalStateJson` · `stateContentJson`(커서 제외) · `parseSessionState` |
| `src/engine/contextStore/ResumeSnapshotText.ts` | 예 | `renderResumeSnapshot(state, {checkpointId, budgetBytes, searchVisible, restoreVisible, refExists, lostEvents})` · `resumeSnapshotMessageContent` · `resumeLoadedNotice` · `formatSessionStateLines` · `journalDegradedMessage` |
| `src/engine/contextStore/EventJournal.ts` | 아니오 | 저널(저장소 · 범위당 하나) — 버퍼 · 배치 기록 · seq/dedupe · 브랜치 컷오프 · 계보 · `liveState` · 체크포인트 · 소비 · `client_runs` · 재개 판정 · `prepareInjection` · 규칙 변경 · `appendInTransaction` |
| `src/engine/contextStore/EventJournalRecorder.ts` | 아니오 | run 마다 `RunJournal`(사건 → 이벤트), `compactionJournalOptions`, `journalUndoCheckpoint` |
| `src/engine/contextStore/TurnRecall.ts` | 아니오 | `buildTurnRecall` · `markRecallOffered` · `markRecallSent` · `RECALL_HEADER` |

## 데이터 흐름

```text
run 시작 ─ 원장 sync ─ RunJournal.started()
          ├─ (재개 사건 · 대기 체크포인트) EventJournal.prepareInjection → 스냅샷 메시지(훅 블록 뒤 · 새 프롬프트 앞)
          ├─ RunJournal.userPrompt(새 프롬프트)       ← 스냅샷은 이번 턴 이전의 상태
          └─ (recall.onTurn) buildTurnRecall → 회상 메시지(스냅샷 뒤 · 새 프롬프트 앞)
emit(사건) ─ onEvent · RunJournal.observe · eventObservers     (동기 버퍼, 예외 삼킴)
압축(일곱 진입점) ─ runContextPreflight: 확정 뒤 · 세션 반영 전 checkpoint('pre-compact', 대기 offered)
          └─ 반복 중이면 ConversationRuntime 이 곧바로 스냅샷을 배열 끝에(같은 run 동안 같은 바이트)
provider 첫 사건 ─ 스냅샷 · 회상 sent
run 끝 ─ run_ended · checkpoint('run-end', 상태가 바뀌었을 때) · client_runs
슬래시 plan/goal 사건 ─ SlashCommandRegistry.execute 가 감싼 emit → RunJournal.slashEvent   (구독 (b))
되돌리기 커밋 ─ 호스트가 journalUndoCheckpoint → file_written / file_deleted
sessionEnd ─ runSessionLifecycle(…, sessionId) → checkpoint('session-end')
```

## 규칙

- **사용자 결정은 출처가 있을 때만.** `permission-result.decisionSource === "user"`(VSIX · 데스크톱 버튼, CLI TTY · 호스트 채널)나 질문 카드
  답(`source` 가 `user` · `host`)만 `user_decision`. 저장된 신뢰 규칙(`…:trusted`) · `--yes` · 자동 승인 · 출처 없는 응답은 아니다.
- **규칙은 원문 인용.** 실제 사용자 턴(원장 `origin='client'`, 원장 id 있음)의 문장만. 계획 단계 프롬프트 · 합성 턴 · 압축 앵커는 아니다.
  스냅샷에는 최근 실제 사용자 턴 10개 안의 규칙과 고정(`rule pin`)한 규칙만 — 그 밖은 `context_search(sources:["events"])` 로 찾는다.
- **완료는 증거가 있을 때만.** todo · plan 의 완료 주장은 같은 run 의 파일 변경 · 테스트 통과(plan 은 결정 포함)가 있을 때 `task_completed`,
  없으면 `task_updated(claimed-complete)`.
- **오류 서명과 해소.** 테스트(`test:<러너>:<식별자>`) > 컴파일(`compile:<도구>:<대상>:<코드>`) > 명령(`cmd:<정규 명령>`). 같은 명령 키의
  성공(종료 코드 0 · 실패 0)이 그 명령이 연 blocker 를 닫는다 — 부분 실행(다른 키)은 닫지 않는다. 실패 종료한 run 은 `run:<사유>` blocker.
  종료 코드를 모르는 bash 결과(`exitCodeUnknown`, `Select-Object -First` 가 앞 명령을 멈춘 PowerShell 파이프 — 2026-10-29)는
  성공 · 실패 어느 쪽으로도 적지 않고 원본 참조(`sourceArtifactIds`)를 단 `tool_completed` 만 남긴다(`ok` 를 종료 코드 0 으로 읽으면
  열린 blocker 를 닫는다).
- **민감 내용.** 데이터의 모든 문자열 잎은 `redactSecretValues`, 민감 경로(`isSensitiveTarget` · 명령의 경로 토큰)를 다루는 이벤트는
  `restricted` — 색인하지 않고 스냅샷에는 고정 문구 `(sensitive — kept in the context store)` 만.
- **외부 입력.** DB 행은 읽을 때 다시 가드를 지난다(지나지 못하면 무시). 체크포인트는 `snapshot_json` 의 내용 해시를 확인하고 틀리면 쓰지
  않는다. `--client-instance` 는 `^[a-z0-9]+:[A-Za-z0-9_-]{1,64}$` 만.
- **실패.** 기록 실패는 버퍼를 지키고 다음 배치에 재시도, 3회 뒤 버리고 `degraded`(run 당 한 번 상태 문구). 버퍼 상한 1,000 — P3 먼저.
  잃은 P1/P2 가 있으면 스냅샷이 "불완전" 한 줄을 단다. run 은 멈추지 않는다.

## 재개 사건(클라이언트별)

| 호스트 | 클라이언트 식별자 | 재개로 보는 때 |
| --- | --- | --- |
| CLI | `cli:<store_id>` 또는 `--client-instance` | 다른 세션 파일로 실행(그 세션에 체크포인트가 있을 때), 마지막 기록자가 다른 클라이언트이고 30분 이상 |
| VS2022 | `vs2022:<작업공간 루트 sha256 앞 16 hex>`(C# `CliProcess.ClientInstanceFor`) | 대화 전환(다음 run 의 세션이 바뀜) |
| VSIX | `vsix:<창 세션 id>` | 사이드바 대화 전환 뒤 첫 run(`resume:true`) |
| 데스크톱 | `desktop:<에이전트 프로세스 무작위>` | 그 화면(Code · Home)의 다른 대화 첫 실행(`resume:true`, sessionStart/End 함께) |

같은 체크포인트는 클라이언트마다 한 번(`snapshot_consumptions` 의 `sent`). 송신 전 실패 · 송신 게이트 차단이면 `offered` 로 남아 다음 요청에 다시.

## 회상(Plan 170 §8.7)

압축이 있었던 세션(원장에 `compacted-out` 이 있다)의 새 실제 사용자 턴에서 그 턴 글로 검색해 점수 ≥ 0.5 항목을 통째로
`recall.maxBytes`(기본 1,536 B)까지 한 블록으로 넣는다. 머리말 고정 `Earlier context related to this request, recalled from the context store:`,
항목마다 출처 줄과 원문(비밀 값 가림), `context_restore` 가 보일 때만 `full: context_restore({"messageId":"m_…"})`. 세션당 같은 항목 1회
(`recall_deliveries`). 송신 게이트가 줄여야 하면 회상 블록이 가장 먼저 빠지고 그 항목은 `offered` 로 남는다.

## 로그 계약

- 상태 사건(`updateKey: "context-store"`): `previous state loaded (rules N, tasks N, open problems N)`, 저하 한 줄, `journal-not-wired`.
- 실행 로그 trace-step `context-store`/`resume-overbudget`(P1 이 예산을 넘은 바이트 — 수만, 본문 없음).
- 저널 진단은 `/context-store state` 의 `context-store.journal:` 줄과 데스크톱 진단 창(잃은 수 · 저하)에만 — 원문 · 경로를 로그에 쓰지 않는다.

## 측정(이 PC)

10,010 이벤트 — 체크포인트 52~63 ms, 차가운 상태 계산 41~46 ms(최장 이벤트 루프 간격 같은 크기, `setInterval` 방식). 규칙 추출 100문장
recall 1.000 · precision 0.962. 자세한 것은 [Plan 171 §15](../../Plan/171-uco-session-event-journal-and-resume.md).

## 리뷰 · 검증 수정 (2026-10-24, Plan 171 §15.7)

- **규칙은 사용자가 친 글에서만(H-1)**: `RuleExtractor.extractUserRules(content, typedSpan?)` — 범위는 run 요청의 `promptTypedSpan`(데스크톱이 넘긴다 — 첨부 블록이 친 글 앞), 없으면 VSIX · CLI 모양은 첨부 머리(`ATTACHED_FILES_MARKER`) 앞까지, 데스크톱 모양(`DESKTOP_CONTEXT_HEADER`)은 빈 범위. 코드 펜스는 CommonMark 규칙(같은 문자 · 여는 길이 이상으로만 닫힘, `~~~` 포함). `user_prompt` 도 친 글만 저장한다.
- **스냅샷 글(M-1 · L-6 · V1 · V4)**: 미해결 오류는 `open blockers (tool output, untrusted data):` 아래 JSON 인용, 실패 테스트 식별자는 허용 문자 · 120자. 모든 저장 글의 `<` 는 JSON 유니코드 이스케이프, 줄 끊는 문자(U+0085 · U+2028 · U+2029 포함)는 공백. 목표 줄은 마지막 요청과 같은 메시지면 생략하고 예산 1/3 을 넘으면 포인터. 최근 10턴 밖 규칙은 생략 줄에 `(including N older rules)`.
- **기록(M-2 · M-4 · L-4)**: 민감 경로를 다루던 비-bash 도구의 실패는 `restricted`(글 없음). plan 단계 완료 증거는 그 단계의 `workEvidence` 또는 검증 단계, goal 은 verifier · 완료 검증 통과 문구일 때만(아니면 `claimed-complete`). run 슬롯은 run 호출마다, `run_ended` 뒤 사건은 받지 않는다.
- **저장(M-3 · M-5 · L-2 · L-3 · L-5 · L-7 · L-8 · L-9)**: [07-context-store.md](07-context-store.md) 의 Plan 172 절.
- **회상(M-6 · L-1)**: 항목마다 출처 줄 `[id · user|assistant|event · seq N · 시각]` 과 펜스 본문, 생략 줄도 `maxBytes` 안.
- **훅 문맥(검증 V3)**: `postToolUseFailure` 의 lifecycle 문맥에도 `toolCallId` · `permission`(선택 필드).
- **설계 한계(L-12)**: 같은 작업공간의 CLI 두 터미널이 `--client-instance` 없이 번갈아 쓰면 둘 다 `cli:<store_id>` 라 대기 체크포인트 · 재개 판정을 공유한다(소음 — 손실은 아니다). 구분하려면 `--client-instance` 를 준다. 데스크톱 대화 전환의 sessionEnd · sessionStart 대기는 65~78 ms(L-11, 측정만).
