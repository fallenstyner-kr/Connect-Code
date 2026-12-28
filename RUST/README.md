# Connect Code — Rust

VS Code / VS 2022 확장 · 하네스 모듈을 Rust 프로그램으로 재구현한 **독립 워크스페이스**.
TypeScript 엔진(`src/`)과 C# 호스트(`vs2022/`)에 의존하지 않고, 같은 프로토콜을
스스로 구현한다.

## 구성

| 크레이트 | 역할 | 원본 대응 |
|---|---|---|
| `engine` | CLI 엔진 — 프로바이더 · 도구 · 권한 · 질문 · 조종 파일 · 웹뷰 렌더러 | `src/cli/` + `src/engine/` + `vs2022/.../Engine/` |
| `harness` | WebView2 비공개 창 — 5개 버튼 시나리오 자동 검증 | `vs2022/ConnectCode.Vs2022.Harness/` |
| `desktop` | WebView2 데스크톱 창 — 설정 + 인프로세스 엔진 | `desktop/` (Electron) |
| `webview/` | 채팅 화면 HTML/JS/CSS (공용) | `src/ui/webview/` |

## 빌드

```powershell
cd RUST
cargo build
```

## 테스트

```powershell
cargo test --workspace   # 결과 줄이 모두 `0 failed` 여야 한다. 시간을 재는 시험은 PC 가 바쁘면 실패할 수 있으니 그 시험만 다시 돌려 본다.
```

### A-1 차분 시험 (원본 CLI ↔ 이 엔진, 같은 입력)

```powershell
# 시나리오(입력) + 기대출력 앵커는 tools/difftool/scenarios/*.json 에 커밋되어 있다.
cargo run -p connect-difftool -- tools/difftool/scenarios/doctor-stub.json tools/difftool/scenarios/run-stub.json `
    --orig "<원본 저장소>/out/cli.js"
# 앵커가 하나라도 없으면 exit 1 (코드가 잡는다). 결과 표는 vsix_plan/A1-차분표.md.
# 원본 좌측이 없으면 우측만 돌리고 표에 사유를 남긴다 (exit 는 그대로 0).
```

`engine` 의 단위 시험은 병렬 스레드로 돈다. `env_vars` 시험은 프로세스 전역 환경변수를
만지므로 모듈 안에서 직렬화되어 있다(`ENV_LOCK`) — 시험 순서를 손으로 맞추지 않아도 된다.

## 하네스 실행 (13 시나리오 검증)

```powershell
$ws = "$env:TEMP\harness-ws"
New-Item -ItemType Directory -Path $ws | Out-Null
# BOM 없이 설정 파일 작성 (BOM 이 있으면 엔진 JSON 파싱이 깨진다)
[System.IO.File]::WriteAllText("$ws\config.json", '{"engine":"openai-compat","baseUrl":"stub://default","model":"stub-model","mode":"edit","permissionMode":"workspaceWrite"}')
[System.IO.File]::WriteAllText("$ws\question-config.json", '{"engine":"openai-compat","baseUrl":"stub://default","model":"stub-model","mode":"edit","permissionMode":"workspaceWrite","stubMode":"ask"}')
.\target\debug\connect-harness.exe $ws "$ws\config.json" "$ws\question-config.json"
# 종료 코드 0 = 전부 통과(실패 시 1~100, 시간 초과 124, 입력 오류 2). 질문 시나리오를 빼면 82개 검사(건너뛴 시나리오는 요약에 "건너뜀 N개"로 표시되고, `--only question` 을 설정 없이 주면 입력 오류 2, `--strict-skip` 이면 건너뜀도 실패로 센다).
```

13개 시나리오 · **93개 검사**(질문 설정 없이 82개 · `--with-daemon` 15개 시나리오 107개):
1. **보내기 버튼** — 입력 → 클릭 → prompt IPC → 엔진 실행
2. **승인 버튼** — 카드 렌더 → Allow Once 클릭 → permissionDecision → 조종 파일
3. **중지 버튼** — 새 카드 → 중지 클릭 → stopGeneration → 조종 파일 → 신속 종료
4. **질문 버튼** — 질문 카드 → 선택지 클릭 → userQuestionDecision → 조종 파일
5. **헤더 select** — modelsList 라벨 렌더 → modelSelected{model} · modeSelected{mode}
6. **렌더 디테일** — reasoning 누적 1블록 · 게이지(입력+출력/창) · 승인 버튼 한국어 라벨 ·
   **마크다운 코드 블록** · **게이지 원형 호** · **도구 카드 stdout/stderr/exit + 접기** ·
   **질문 자유입력 + 카운트다운** · **카드 수 상한(도구 카드 650개 → 활동 카드 ≤500)** ·
   **Allow Always: 비critical 은 뜨고 critical 은 안 뜬다**(원본 규칙)
7. **에이전트 카드**(plan/44) — 끝 이벤트가 같은 카드를 완료로 바꿈 · 턴 종료·중지가 열린 카드를 닫음 · `stub://` ALWAYS_ON 하위 에이전트(별도 데이터 루트)가 화면에 닿아 완료로 끝남
8. **하위 에이전트 호출**(plan/46) — 모의 서버 · AUTO `call_sub_agent` 의 답이 메인에 돌아오고 길이 한도로 잘린 답은 표시됨
9. **작업 위임** — `delegate_task` 의 보고가 메인에 돌아옴(전용 git 저장소)
10. **도구 검색** — 축약 도구 목록에서 `subagent` 검색으로 `call_sub_agent` 가 열림
11. **도구 호출 한도** — 정한 라운드에서 멈추고 `[알림]` 으로 알림 · 같은 읽기 반복 거절 · 끝나기 전 안내
12. **프로필 모델** — 프로필을 고른 하위 에이전트는 그 모델로, 메인 에이전트는 저장된 서버 대신 앱 서버로 요청

질문 시나리오를 빼면 82개 검사. `question-config.json` 을 주면 11개가 추가된다.

2026-12-10 plan/15 로 하네스 자체의 결함을 고쳤다 — 검사 수는 46 → 58(승인한 도구가 실제로 실행됐는지, 거부한 도구가 실행되지 않았는지, 엔진 종료 코드, critical 카드의 Allow Always 숨김을 실제 카드로 확인).
- **종료 코드는 실패 검사 수를 따른다**(이전엔 보내기 시나리오의 실패가 코드에 반영되지 않았다). 256건이 0 으로 돌아가지 않는다.
- **멈추지 않는다** — 감시 스레드가 전체 제한(기본 600초, `CONNECT_HARNESS_TIMEOUT_SEC`)을 넘기면 시나리오 이름과 함께 종료 코드 124 로 끝내고, 워커 패닉은 101. 엔진이 일찍 죽으면 60초를 채우지 않고 그 자리에서 stderr·오류 이벤트와 함께 실패한다.
- **입력을 먼저 검사한다** — 설정 파일이 없거나 JSON 이 깨졌거나 BOM 이 있으면 시작 전에 사유와 함께 종료 코드 2.
- **실행마다 조종·세션 파일이 따로**(`control-N.json` · `session-N.json`) — 앞 엔진과 파일을 나눠 갖지 않고, 끝나면 지운다. 조종 파일 기록은 엔진의 `control::*` 원자 기록기를 그대로 쓴다.
- WebView2 데이터 폴더는 exe 옆이 아니라 임시 폴더(`connect-harness-wv-<pid>`)이며 끝나면 지운다(남은 것은 6시간 뒤 다음 실행이 정리).
- **자식 엔진은 사용자 데이터 폴더를 쓰지 않는다**(2026-12-22) — 데이터·로그·Claude 홈·`APPDATA` 를 임시 폴더(`connect-harness-data-<pid>`)로 돌리고 끝나면 지운다. 사용자의 공용 훅·하위 에이전트·MCP 설정이 검증 결과를 바꾸지 않고, 검증 기록이 사용자 폴더에 남지 않는다.
- 작업 폴더 인자는 상대 경로여도 된다(시작할 때 절대 경로로 바꾼다).

과거에 "시나리오 3·4 가 엔진 자식을 거두지 않아 멈는다", "시나리오 3의 잔여 1건은 하네스
순서 문제이고 엔진·웹뷰 결함이 아니다" 라고 적혀 있었으나 **둘 다 엔진 결함**이었다
(BUG-002 Allow Once 의 영구 trust 저장 · BUG-003 `ask_user_question` 의 승인 카드 소모).
2026-11-14 Phase 9 에서 수정 → 41/41 통과. Phase 10(G-등급 UI 구현) 에서 검사 5종 추가 → **46/46**.

2026-11-15 에 시나리오 3(중지) 이 3건 다시 깨졌다. 원인은 하네스 순서가 아니라
`p16_admission::parse_control_prompts` 가 **빈 텍스트의 abort-redirect를 드롭**한 것 —
`{"prompts":[{"text":" ","mode":"abort-redirect"}]}` (순수 중지 · 하네스·데스크톱 규격) 가
`trimmed_text` 의 빈 문자열 필터에서 파싱 자체를 안 했다. 엔진은 승인 카드 대기 루프에서
중지를 못 보고 300초 잠겼다(원본 `PromptQueue.createItem` 은 text를 요구하지 않는다).
파서에서 abort의 빈 텍스트를 허용 → abort 후 종료 **31,283ms → 280ms**, 하네스 **46/46** 복구.
상세는 `source-revision.md`.

## 이번 라운드 배선 (2026-11-15)

- **Phase 0 대화 루프 5종 완료** — L-03 스트리밍 SSE 파싱(가짜 SSE 서버 4항목 + abort 1초) · L-05 p16_admission 배선(조종 분류 통일) · L-13 모드별 도구 노출(readOnly 트림) · L-14 생성 파라미터(top_p/top_k/reasoning_effort 실제 HTTP 요청) · L-15 /plan-execute 목적 전달.
- **Phase 2 ② 인라인 정본화 확정** — 원본 자산 배선(①) 착수 전제 실측에서 main.js 요구 DOM ID 27개 중 16개 결손 확인 → 하네스 46개 전멸 예상. 계획서 되돌림 기준(40개 미만)이 착수 전에 충족 → 재질문 → 사용자 선택으로 **② 인라인 정본화 유지** 확정.
- **Phase 3-A 데스크톱 5종 완료** — D-03 엔진 1개 유지(실행 중 프롬프트는 조종 inbox queue) · D-08 작업 폴더 선택(설정 파일 workspace 키 최우선 + 최근 5개) · D-09 설정 화면 확장(settings:save + schema 열거 검증 + API 키 SecretStore) · D-12 Home/Code/Cowork 가짜 탭 제거 · D-13 EngineHost 재사용. **데스크톱 창 GUI 실측 1회** — 창 실측 성공(Connect Code·814×598·고유색 147~239종), desktop/harness 동일 구성 SHA256 확인.
- **Phase 4 미배선 4개 묶음 완료** — ① 컨텍스트 게이트(p9/p11/p17/p18/compact_quality 배선, contextWindow 이벤트) · ② 도구 정규화(provider.rs::normalize_turn, tool_name/text_tool_call) · ③ 설정(env_vars/schema/workspace_guard 배선) · ④ 되돌리기(undo.rs + /undo·/redo slash). **미배선 33 → 19**.
- **결정 5** — dist/vscode · dist/vs2022 가짜 VSIX 삭제.
- **미구현** — OS 자격 증명 저장소(원본은 Electron `safeStorage`) · `EngineHost` 재사용(`next_line()` 스텁).
- **미검증** — 데스크톱 창에서 승인 카드 클릭·질문 답변 (`../Report/QA-데스크톱-GUI-실측-2026-11-15.md`).

## 데스크톱 앱

```powershell
.\target\debug\connect-desktop.exe
```

설정 파일: `%USERPROFILE%\Connect Code\config.json` (CLI · IDE 와 함께 쓴다. `CONNECT_CODE_DATA_DIR` 로 옮긴다).
작업 폴더: 실행 인자의 폴더 → 저장된 폴더(`config.json` 의 `workspace`) → `CONNECT_WORKSPACE` → 공용 데이터 폴더의 `workspace/`.

데스크톱이 처리하는 웹뷰 메시지: `prompt` · `permissionDecision` · `userQuestionDecision` ·
`stopGeneration` · `ready` · `modeSelected` · `modelSelected` · `attach` · `settings:get` ·
`settings:export`. 승인 응답은 조종 파일로 전달되며 `allowAlways` 만 신뢰 저장소에
기억한다(`allowOnce` 는 이번 호출만). 신뢰 규칙은 원본과 같이 **경로가 없으면 "이
작업공간에서 이 도구"** 이고, `critical` 은 호출마다 다시 판정되어 지름길을 타지 않는다.
설정 화면·내보내기 사본은 민감 키(`key`·`token`·`secret`·`password`·`credential`) 를
숨기거나 제거한다. 엔진 stderr 는 화면에 warning 카드로 보인다.

## 프로토콜

- **엔진 → 웹뷰**: stdout JSON Lines (`streamStart` · `streamChunk` · `toolStart` ·
  `permissionRequest` · `userQuestion` · `finalAnswer` · `streamEnd` …)
- **웹뷰 → 호스트**: `window.chrome.webview.postMessage` (IPC) — `prompt` ·
  `permissionDecision` · `userQuestionDecision` · `stopGeneration` · `ready` ·
  `modeSelected{mode}` · `modelSelected{model}` · `attach{path}` ·
  `settings:get` · `settings:export{path}`
  웹뷰는 **WebView2 를 먼저** 보고 wry(`window.ipc`) 를 폴백으로 쓴다. 순서를 바꾸면
  WebView2 에서 메시지가 삼켜진다.
- **엔진 → 웹뷰 `modelsList`**: `{ "value": [모델이름…], "selected": "이름" }`.
  객체 배열이 아니다 — 원본 `main.js` 가 이 모양을 기대한다.
- **호스트 → 엔진**: 조종 파일 `<조종>.inbox/*.json` — `prompts` (queue · inject ·
  abort-redirect) · `responses` (permission · question). 250ms 폴링, 읽기 전 rename.

## 스텁 프로바이더

`baseUrl: "stub://<이름>"` 이면 네트워크를 나가지 않는다.
- 기본: `bash` 도구를 한 번 호출 → 승인 카드 → 도구 결과 → 텍스트 답
- `stubMode: "ask"`: `ask_user_question` 도구를 호출 → 질문 카드
- `CONNECT_STUB_<이름>` 환경변수(JSON)로 대본을 덮어쓸 수 있다

## 주의

- 설정 파일은 **BOM 없이** 작성할 것. PowerShell 5.1의 `Set-Content -Encoding UTF8`은
  BOM을 붙인다 — `[System.IO.File]::WriteAllText` 를 써라.
- 조종 인박스 이름 규칙: 조종 파일 이름에서 `.json` 을 **뗀 뒤** `.inbox`
  (`control.json` → `control.inbox`). 원본 C# `InboxFor` 와 같다.
