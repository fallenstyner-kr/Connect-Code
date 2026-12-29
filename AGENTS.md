# AGENTS.md

## 1. Project Overview

- 프로젝트 이름: `connect-code`
- 목적: 로컬 LLM과 OpenAI-compatible 서버를 중심으로 동작하는 프라이빗 AI 코딩 에이전트
- 현재 워크스페이스는 **Rust 재구현**(`RUST/`)이다. 원본(TypeScript/Node 엔진 + C# 호스트 + Electron)은 `D:\0.Mac_backup\Connect-Code_GUI` (커밋 `32965b8`, `v8.1.0-330`)에 있다 — `RUST/source-revision.md` 참조.
- 호스트는 **셋**: CLI 엔진(`RUST/engine`) · WebView2 검증 하네스(`RUST/harness`) · 데스크톱 앱(`RUST/desktop`, tao/wry). 세 호스트가 `connect-engine` 하나를 공유한다.
- 주요 언어/스택: Rust 2021 (serde · tokio · reqwest · tao/wry)
- 실행 환경:
  - OS: macOS / Linux / Windows (개발: Windows)
  - Rust

## 2. Golden Rules for Agents

1. **먼저 읽고, 나중에 수정한다.**
   - 관련 파일, README, package.json, 설정 파일을 먼저 확인한다.
   - 전체 구조를 모른 채 대규모 리팩터링하지 않는다.

2. **작게 수정하고 검증한다.**
   - 요청 범위 밖의 변경은 하지 않는다.
   - 한 번에 많은 파일을 바꾸기보다 작은 단위로 수정한다.

3. **수정한 내용은 항상 기록을 남긴다.** 단, 어디에 남기는지가 정해져 있다.

   | 파일 | 무엇을 쓰나 |
   | --- | --- |
   | `code-map.md` | **구조만.** 어떤 모듈이 무엇을 책임지고 어디에 있는가 |
   | `source-revision.md` | **변경 이력.** 무엇이 언제 왜 바뀌었는가, 어떤 결함을 어떻게 고쳤는가 |
   | `explan/` | 함수·모듈 상세와 테스트 목록 |

   - 구조가 실제로 바뀌었으면 `code-map.md`의 **해당 절을 고친다**. 아래에 날짜 절을
     덧붙이지 않는다.
   - 판별 기준: **제목에 날짜를 쓰고 싶어졌다면 `source-revision.md`에 쓸 글이다.**
   - 함수의 내용이 변경되었을때에는 explan폴더의 파일의 내용과 함수기능 정보등을 기록한다.

4. **실행 가능한 결과를 남긴다.**
   - 수정 후 가능한 테스트/린트/타입 체크를 실행한다.
   - 실행하지 못한 검증은 이유와 대체 확인 방법을 보고한다.

5. **비밀값을 절대 노출하지 않는다.**
   - `.env`, API 키, 토큰, 인증서, 개인 정보는 출력/커밋하지 않는다.
   - 예시는 반드시 더미 값으로 작성한다.

6. **사용자 지시가 최우선이다.**
   - 이 파일보다 사용자의 명시 지시가 우선한다.
   - 하위 폴더에 더 가까운 AGENTS.md가 있으면 해당 규칙을 우선한다.

7. **Temp 파일 (임시 파일)은 사용후 바로 삭제한다.**
  - 임시파일은 임시파일 폴더(temp)에 작성한다.
  - 임시폴더에 작성한 임시파일은 시험이 끝나는 즉시 삭제한다.

## 3. Repository Map
   - Rust 포트 구조: `RUST/codemap.md`를 참조한다.
   - 원본(TypeScript/C#) 구조: `explan/00-INDEX.md`를 참조한다.
   - 내용변경이 있을때 codemap 파일을 수정한다.

## 4. Code Style

- 명확한 이름을 사용한다.
- 불필요하게 복잡한 추상화를 만들지 않는다.
- 기존 코드 스타일을 우선한다.
- 함수는 가능한 작게 유지한다.
- 예외 처리는 구체적으로 한다.
- 로그는 문제 해결에 필요한 수준으로 남기되, 비밀값은 마스킹한다.
- 한국어 주석은 허용하되, 공개 라이브러리/오픈소스 코드라면 영어 주석을 우선한다.

## 5. Rust Rules

- 타입 힌트를 가능한 추가한다.
- 파일/네트워크/프로세스 작업에는 예외 처리를 둔다.
- 데이터 처리 코드는 인덱스/타임존/결측값을 명시적으로 처리한다.

## 6. Frontend / Webview Rules

- 접근성 기본 요소를 지킨다.
- API 호출 실패, 로딩, 빈 데이터 상태를 처리한다.
- 민감한 키를 프론트엔드 번들에 넣지 않는다.
- UI 변경 시 모바일/데스크톱 레이아웃을 함께 고려한다.

## 7. Security Rules

- `.env`, `*.pem`, `*.key`, `id_rsa`, 토큰 파일은 커밋 금지.
- 사용자 개인 정보, 계정, 이메일, 전화번호, 주소는 로그에 남기지 않는다.
- 명령 실행, 파일 삭제, 대량 변경은 최소 권한 원칙을 따른다.
- 외부 URL 다운로드 스크립트는 출처와 체크섬을 명시하는 것을 권장한다.
- SQL/쉘 명령 조립 시 입력값 검증 또는 파라미터 바인딩을 사용한다.

## 8. Connect Code Specific Rules

### 8.1 Version Management

- 버전은 `RUST/Cargo.toml`의 `[workspace.package] version` 하나에서 관리한다(하위 crate는 `version.workspace = true`).
- 버전 갱신 규칙: `X.Y.Z` 기준. 메이저 업데이트는 `Y`를 1 올리고 `Z`를 0으로 리셋. 마이너(패치) 업데이트는 `Z`만 1 올림.
- 예: `1.0.10` 다음 마이너는 `1.0.11`, 메이저는 `1.1.0`.
- 버전 문자열이 따로 박힌 파일(올릴 때 함께 바꾼다): `RUST/wrapper/vscode/package.json`(빌드가 `src/version.ts` 를 동기화) · `RUST/wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest` · `Properties/AssemblyInfo.cs`(3줄) · `ConnectCodePackage.cs`(`InstalledProductRegistration`). 빌드 뒤 `git status` 로 남은 변경이 없는지 본다.
- 갱신 전 반드시 현재 버전을 다시 읽는다(외부에서 수정될 수 있음). 다운그레이드 금지.

### 8.2 Feature Flags

- `Business Agent / Office UI`는 **범위에서 제거되었다(2026-08-08 사용자 지시).** "허락 전까지 보류"가 아니라 요구 사항 자체를 삭제한 것이다.

### 8.3 Project Structure

- CLI 구현의 출처는 `RUST/engine/src/main.rs`다. 원본 `src/cli/`는 이 워크스페이스에 없다.
- 모든 설치는 global이 아니라 venv 또는 프로젝트 로컬 환경에서 진행한다.
- 이 워크스페이스는 git 저장소가 **아니다** — 독립 복사본이다. 커밋/푸시는 원본 저장소(`D:\0.Mac_backup\Connect-Code_GUI`, 기본 브랜치 `master`)에서 사용자가 요청할 때만 수행한다.
- 1.2.22 부터 **작업 폴더에는 설정·상태 파일을 만들지 않는다.** 작업공간별 상태(`claude-addons.json` · `hooks.json` · `skills/` · `plugins/` · `commands/` · brain · 되돌리기 · `trust.json` · `pending_draft.json` · 워크트리 등)는 모두 공용 데이터 루트의 `workspaces/<slug>-<key>/`(`storage::root(workspace)`)에 둔다. 단 **에이전트 설정 `agents_config.json` 은 작업공간별이 아니라 공용 데이터 루트의 파일 하나**다(`agent_manager::primary_agents_config_path`). 예전 `<작업 폴더>/.connect-code/` 는 처음 한 번 그쪽으로 **복사**되고 원본은 그대로 남는다(`storage::migrate_legacy_once`). 기본 공용 데이터 루트는 사용자 홈의 `Connect Code/`(`%USERPROFILE%\Connect Code` / `~/Connect Code`, env `CONNECT_CODE_DATA_DIR`로 재정의)이며 실행 로그(`logs/`, env `CONNECT_CODE_LOG_DIR`로 재정의)·실행 이력(`logs/run-history.jsonl`, `last-run.json`)·공유 환경변수(`.env`)·설정(`config.json`)·시크릿(`secrets.json`)·세션(`workspaces/<slug>-<key>/session.json`)도 같은 곳이라 CLI·Desktop·IDE가 함께 공유한다. 새 코드는 작업 폴더 경로를 직접 조립하지 말고 `storage::root`/`storage::path` 만 쓴다.

## 9. Git / PR Instructions

- 커밋 메시지 형식:

```text
[type] short summary

- what changed
- why changed
- validation
- swept        (결함 수정일 때만)
```

한쪽을 고치면 "이 결함은 해결됨"이라는 인상이 남아 나머지가 오히려 더 오래 방치된다.
그리고 올바른 구현이 저장소 안에 이미 있다는 사실이 발견되지 않아, 다음 사람이 처음부터 설계한다.

`NOT_CALLED_BY_RENDERER`가 쓰는 것과 같은 사고방식이다 — **사유와 함께 등재하고, 사유가 참이 아니게 되면 드러나게 한다.**

- PR/작업 완료 보고에는 다음을 포함한다.
  1. 변경 요약
  2. 수정 파일 목록
  3. 실행한 검증
  4. 남은 리스크/주의점

## 10. When Editing Existing Code

1. 관련 파일을 찾는다.
2. 실패 원인을 재현하거나 로그를 확인한다.
3. 최소 수정안을 만든다.
4. 테스트 또는 간단 실행으로 확인한다.
5. 결과와 한계를 보고한다.

## 11. When Adding New Features

1. 요구사항을 짧게 정리한다.
2. 기존 구조에서 들어갈 위치를 찾는다.
3. 작은 MVP부터 구현한다.
4. 설정/문서/테스트를 함께 갱신한다.
5. 사용 예시를 남긴다.

## 12. Forbidden Unless Explicitly Asked

- 대규모 폴더 재구성
- 의존성 대량 변경
- 포맷터로 전체 파일 무차별 재포맷
- 테스트 없이 핵심 로직 교체
- 비밀값 출력 또는 커밋
- 사용자 데이터 삭제
- 라이선스/저작권 헤더 제거
- VSIX 산출물 생성 (사용자 명시 전)

## 13. Code Map

- 코드를 변경하기 전에 코드의 현재 상태와 구조를 확인하기위해 code-map 파일을 읽는다(Rust 포트는 `RUST/codemap.md`, 원본은 `explan/00-INDEX.md`).
- 항상 코드의 상태를 변경하거나 추가/삭제를 한 경우에는 code-map 파일을 항상 새로운 변경된 상태로 업데이트 한다.
- `explan/` 폴더는 code-map보다 더 깊은 수준(실제 함수/클래스 이름, 입출력 파라미터, 로직)으로 **원본(TypeScript/C#)** 파일을 설명하는 문서다. 원본 코드를 변경/추가/삭제한 경우, 해당 파일을 다루는 `explan/` 문서(및 `/autopilot`·`/plan-execute`·`/goal`·`/ultrawork` 로직에 영향을 준 경우 `explan/loops/`의 관련 문서)도 함께 최신 상태로 갱신한다.
- Rust 포트(`RUST/`) 변경은 `RUST/codemap.md`와 `RUST/source-revision.md`에 기록한다.

## 14. Maintenance

- AGENTS.md는 프로젝트가 바뀔 때 함께 갱신한다.
- 불필요하게 긴 지시는 제거한다.
- 실제로 에이전트가 따라야 하는 명령만 남긴다.
- 루트 규칙과 하위 폴더 규칙이 충돌하지 않도록 관리한다.

## 15. Recent Major Changes (최신 2026-12-29, 아래로 갈수록 오래됨)

- **메모리 줄이기 (2026-12-29, v1.4.11 위)**: MCP 서버는 부를 때 켜고 쉬면 끈다(`mcp_host.rs`, 도구 목록은 `mcp_tool_cache.rs` 가 기억), 화면은 GPU 없이 그린다(`desktop/src/webview_options.rs`). **동작 변화: 도구 목록을 아는 stdio 서버는 앱과 함께 켜지지 않고, 처음 부를 때 켜지는 시간만큼 기다린다. 쓰던 서버는 10분 쉬면 끈다.** 되돌리는 설정은 `integrations.mcp.startOnDemand`·`idleMinutes`·서버별 `keepRunning`·`ui.gpuAcceleration`. 지킬 것: 새 WebView 는 `webview_options::builder` 로만 만든다(옵션이 다르면 창이 만들어지지 않는다). MCP 서버를 켜는 새 경로는 승인을 다시 확인한다(`McpHost::reapply` → `connect`). 켜고 끄는 것이 엔진이 읽는 목록을 바꾸면 안 된다. `RUST/source-revision.md` 참조.
- **멀티 에이전트 결함 59건 수정 (2026-12-29, v1.4.11 위)**: 전수 점검(`plan/49`)의 P0 1건(죽은 모델 서버를 기다리다 멈춤)·P1 12건·P2 46건. **동작 변화: 로컬 A2A 토큰은 PC 에 하나, `run_check` 는 파일을 고치거나 결과 파일을 쓰는 옵션을 거절하고, `background_output` 은 30초까지 기다리며, 하위 에이전트는 긴 지시·붐비는 서버에서 더 오래 기다린다.** 지킬 것: 하위 에이전트가 파일을 바꾸는 새 도구는 `UndoManager::side_step` → `leave_changes` 로 되돌리기에 남긴다. 원격 A2A 를 다시 보내는 것은 연결 실패·바쁨뿐이다(`is_retryable_send_error`). `agents_config.json` 을 읽고 다시 쓰는 코드는 `SessionFileLock` 을 잡는다. `workers.json`·`agents.json` 은 `update` 로만 고친다. 위임 워크트리에서 열리는 저장소는 `tools::worktree_project` 로 원래 프로젝트를 찾는다. `RUST/source-revision.md` 참조.
- **데스크톱 제어 결함 31건 수정 (2026-12-29, v1.4.11 위)**: 전수 점검(`plan/48`)의 P0 3건(응답 없는 앱에서 멈춤)·P1 12건·P2 16건. **동작 변화: `/desktop dry-run <요청>` 은 셸·파일 쓰기도 막고, 연 앱이 앞에 온 것을 확인하지 못하면 글자를 보내지 않으며, 화면 제어는 PC 에서 한 번에 한 창만 하고, `desktop.keepImages` 는 이미지가 온 차례를 센다(한 차례 4장까지).** 지킬 것: 창을 앞으로 올리는 코드는 `windows/ffi.rs::bring_back`·`activate` 만(시간 제한이 있다). 화면 제어 입력을 이벤트·로그에 내보내는 새 경로는 `report::masked_input` 을 거친다. 새 승인을 요청하는 자리는 `runner.rs::ask_again` 을 쓴다. 데스크톱에서 엔진을 끝내는 새 경로는 `clear_after_engine_exit` 를 부른다. `agent.rs` 의 시험 모듈은 파일 끝에 둔다 — 설정 기본값 시험이 첫 시험 모듈 앞까지만 읽는다. DC-30·DC-33 은 실제 장비 확인 전이라 남겼다. `RUST/source-revision.md` 참조.
- **`/notepad` · `/project-memory` (2026-12-28, v1.4.11 위)**: 모든 요청에 실리는 메모를 사용자가 쓰는 명령(`memory_commands.rs`). **모델용 쓰기 도구는 만들지 않는다** — 모델이 읽은 글이 이후의 모든 요청에 지시로 남을 수 있다. 지킬 것: 이 명령과 그 답은 대화·실행 로그에 넣지 않는다(`is_memory_command`). 대화 중 바뀐 지시를 알리는 글은 대화를 다시 읽을 때 걷어낸다(`drop_system_updates`). 모델의 답 없이 상태를 바꾸는 명령을 더하면 데스크톱의 `changes_state_again` 에도 더한다. `RUST/source-revision.md` 참조.
- **49차 QA 결함 121건 수정 (2026-12-28, v1.4.10 위)**: 사용자 관점 QA(`Report/QA-종합-2026-12-27-v1.4.10-49차-사용자관점.md`)의 S0~S3 전부 — 옛 한글 파일·셸 출력 형식, 되돌리기, 여러 창, API 키가 다른 서버로 가던 것, 노트, 문서 읽기, 권한, 설정 이름, 편집기, VS Code 설정. **동작 변화: 키·비밀번호 파일을 읽을 때 묻고, MULTI-EDIT 은 깨끗한 git 저장소에서 일을 하위 에이전트에게 나누며, 중지는 기다리던 "지금 반영" 지시도 멈추고, API 키는 저장할 때의 서버에만 보낸다.** 지킬 것: 셸이 쓴 파일의 형식 판정은 `shell_text.rs` 한 곳이고 **모르면 고치지 않고 알린다**. 키를 고르는 규칙은 `config::pick_stored_key`, `secrets.json` 을 쓰는 코드는 `SecretStore::update_at_file` 만. 민감 파일 질문의 예외는 `PermissionPolicy::secret_exempt` 한 곳. 이름이 둘인 설정은 `SETTING_NAMES` 표에 더한다. 플러그인에서 새로 읽는 것은 `claude_compat::plugins_enabled` 를 거친다. 실행 끝의 저장은 `save_turn`, 실행이 이어지는지는 `streamEnd.continues`. **git 이 제때 답하지 않은 것을 "없음"으로 읽지 않는다**(`multiedit::head_state`, `p13_merge::BranchState::Unknown`). **쉬는 엔진을 끄는 코드는 `retire_idle_engine` 만 부른다** — 뒤에서 도는 하위 에이전트가 엔진과 함께 죽는다. 편집 칸을 새로 만들면 `ownUndo` 를 붙인다. **모드 값이 틀리면 지시를 실행하지 않는다**(`Settings::mode_problem`) — 지시를 받는 새 경로(남의 요청을 받는 A2A 서버 포함)는 이것을 먼저 본다. `RUST/source-revision.md` 참조.
- **전체 기능 전수 점검 결함 61건 수정 (2026-12-27, v1.4.9 위)**: 화면 편집기·설정 가져오기·설치기·백그라운드 화면 제어·중지·되돌리기·모델 창·Anthropic 요청. **동작 변화: 터미널 승인 `y` 는 이번 한 번(`a` 가 항상), 실행 중 폴더 변경은 확인을 받고, 업그레이드는 옛 설치 위치·데이터 폴더를 이어받는다.** 지킬 것: 세션 파일을 읽고 다시 쓰는 코드는 `SessionFileLock` 을 잡는다. 모델을 부르기 전에 끝나는 새 경로는 `record_unanswered_turn` 으로 지시를 대화에 남긴다. 백그라운드 입력에 클릭류 단계를 더하면 `bg_target_unchanged` 를 거친다. 가져오기로 바뀌는 설정을 더하면 미리 보기(`preview_import_settings`)에 보이는지 본다. 같은 날 묶음에 셸 제한 시간 연장(CPU 를 쓰는 명령은 2번까지)도 있다. `RUST/source-revision.md` 참조.
- **긴 대화를 다시 읽는 서버를 300초에 끊던 것 (2026-12-24, v1.4.7 위)**: 첫 토큰 전후의 대기 한도는 `provider.rs` 의 `StreamWait` 한 곳. 신호를 보내는 서버는 프롬프트 크기만큼 더 기다린다. **대화 앞부분을 고치는 코드는 서버 캐시를 통째로 깬다 — 조금만 줄일 거면 고치지 말고, 고칠 거면 크게 줄인다.** `RUST/source-revision.md` 참조.
- **도구 반복(tool-loop)으로 멈추던 것 (2026-12-24, v1.4.6 위)**: 반복 감지는 `tool_loop.rs` 한 곳. "바뀌지 않음" 답은 같은 읽기에 한 번만 주고, 안내에 직전 결과를 싣고, 진행이 있으면 안내 횟수(2번)를 다시 채운다. **실행 전에 막힌 호출도 턴 끝에 실행 로그로 남는다 — 새 차단 가지는 도구 결과만 남기면 된다.** `RUST/source-revision.md` 참조.
- **긴 실행의 엔진 메모리 증가 (2026-12-24, v1.4.5 위)**: 누수가 아니라 NT 힙 단편화였다 — `connect-engine.exe` 를 세그먼트 힙으로 돌린다(`engine/engine.manifest`, `engine/build.rs` 의 링크 인자). **메모리를 잴 때는 실행 여러 번이 아니라 한 실행을 수백 단계로 늘려 본다.** `RUST/source-revision.md` 참조.
- **되돌리기·대화 저장의 메모리 줄이기 (2026-12-24, v1.4.4 위)**: `undo.json` 은 바뀐 것이 없으면 다시 쓰지 않고 다른 창이 바꿨을 때만 다시 읽는다(`UndoManager.saved`) — **체크포인트에 새 상태를 더하면 직렬화에 포함돼야 저장된다.** 파일 상한(30개·10MB)에서 빠진 기록은 다음 실행 시작 때 메모리에서도 놓는다. 큰 파일은 `storage::atomic_write_with` 로 흘려 쓴다. 실행이 끝나면 `heap_trim` 이 빈 힙을 돌려준다(Windows 만). `RUST/source-revision.md` 참조.
- **백그라운드 모드의 메뉴·펼침 목록 (2026-12-23, v1.4.3 위)**: **원래 창 되돌리기의 예외 — 이번 입력이 메뉴·목록을 열었으면 대상 앱을 앞에 둔 채**, 닫히거나 실행이 끝날 때 되돌린다(`RunState.bg_held`·`release_front`). UWP 목록 항목은 UI Automation 으로 누르고 콤보 상자 목록도 캡처한다. VS Code 명령 팔레트·RUN 모드 카드가 끼는 경우는 남은 한계. `RUST/source-revision.md` 참조.
- **plan2 성능·복원력 묶음 + 템플릿 수정 (2026-12-22, v1.4.3 위)**: 캐시 공유 압축·압축 뒤 상태 복원·턴 결과 합산 예산·재시도 폴백·대체 모델·MCP 병렬 접속·큰 MCP 도구 지연·첨부 이미지 축소·잘린 셸 출력 보관, 템플릿 창의 수정. **동작 변화: `explore` 위임은 읽기 전용.** 만들지 않은 항목(P2-12·19·22·24·35 등)과 이유는 `RUST/source-revision.md`. `RUST/source-revision.md` 참조.
- **P5 macOS·Linux 드라이버 (2026-12-22, v1.4.3 위)**: `desktop/unix/`(X11·Hyprland·macOS). 설정 `desktop.experimentalUnix`(기본 꺼짐)를 켜야 쓰인다. **실기에서 돌리지 않았고 타입 검사만 했다.** Hyprland 는 비상 정지를 볼 수 없어 읽기 전용. `DesktopDriver` 를 바꾸면 이 구현들은 Windows 빌드에서 일부만 컴파일되니(`mac.rs` 는 전혀) 따로 확인한다. `RUST/source-revision.md` 참조.
- **P4-10 연속 화면 Phase A 1차 (2026-12-22, v1.4.3 위)**: `desktop_watch`(바뀐 장면 최대 6장) · 화면 기본 형식 **JPEG**(`desktop.imageFormat`·`visionSpeed`) · 입력 뒤 고정 300ms 대신 화면이 가라앉을 때까지 · 모델이 본 화면과 첫 클릭 자리가 다르면 누르지 않음. **연속 화면 표지는 `+` 로 이어 붙어 `keepImages` 에서 한 장으로 센다.** Phase B(실시간 WebSocket)는 붙일 세션이 없어 만들지 않았다. `RUST/source-revision.md` 참조.
- **P4-8·P4-6 백그라운드 모드 (2026-12-22, v1.4.3 위)**: `desktop.executionMode: "background"` + `desktop_bind` — 승인한 앱 하나의 창만 보고 포인터·앞 창 없이 누른다(UI Automation Invoke, 그 밖은 창 메시지). **UI Automation 실행은 대상 창을 앞으로 가져온다(실기 확인)** — `run_background` 가 원래 창을 되돌리니 새 입력 경로를 더하면 같은 처리를 거친다. 화면 전체로 물러서지 않는다. **UWP·Electron·Chrome·관리자 창은 실기 미확인.** `RUST/source-revision.md` 참조.
- **P4-2 번호 선택 (2026-12-22, v1.4.3 위)**: `/numbers`·`/click N`·`/numbers off` — 모델 없이 앞 앱 컨트롤에 번호를 띄우고 고른다. 누르기는 `desktop_act` 와 같은 경로이고 **카드를 반드시 낸다**(AUTO 제외). 없는·만료된 번호는 추측하지 않는다. `RUST/source-revision.md` 참조.
- **P4-1 화면 표시 (2026-12-22, v1.4.3 위)**: `desktop_act` 의 `label`·`box`·`line`(입력 아님·승인 없음)을 데스크톱 앱의 클릭 통과 덧씌움 창(`desktop/src/mark_overlay.rs`)이 그린다. 캡처에서 뺄 수 없으면 띄우지 않는다. **이 창은 `close_forward` 소유자 가드의 예외다 — 최상위 창을 더 만들면 그 가드를 함께 본다.** 다중 모니터·배율 혼합은 실기 미확인. `RUST/source-revision.md` 참조.
- **P4-7 제어 중 창 접기 (2026-12-22, v1.4.3 위)**: `desktop.foldHostWindow`(기본 꺼짐). 접을지는 `desktop_control::fold_after` 한 곳에서 엔진 출력으로 정한다 — **답해야 하는 카드를 새로 만들면 여기에 펼침 신호를 더한다.** `RUST/source-revision.md` 참조.
- **P4-9 Dry-run (2026-12-22, v1.4.3 위)**: `desktop.executionMode: "dry-run"` · `/desktop dry-run <요청>` · 도구 인자 `dry_run` — 화면 읽기·대상 고정·위험 판정까지 하고 입력은 0. 드라이버를 `DryRunDriver`(쓰기 전부 거절)로 감싼다. **화면 제어에 새 입력 경로를 더하면 `DryRunDriver` 도 함께 막는다.** `RUST/source-revision.md` 참조.
- **P4-4 긴급 중단 (2026-12-22, v1.4.3 위)**: 화면 제어 중 **Esc 두 번(1초)·길게 누르기 = 비상 정지**(실행 전체·대기 명령까지), **Esc 한 번·키·마우스 = 입력 보내는 중일 때만 그 묶음 중단**(예전 "Esc 한 번 중지"를 바꿨다). 엔진 저수준 훅(`desktop/interrupt.rs`·`windows/input_watch.rs`)이 주 감시이고 호스트 훅은 예비다. 훅을 못 걸면 입력하지 않는다. **물리 Esc 는 실기 미확인.** `RUST/source-revision.md` 참조.
- **v1.4.3 / P4-3·P4-5 (2026-12-21)**: **MCP 도구 이미지를 모델에 전달**(`integrations.mcp.passImages` 기본 꺼짐·PNG/JPEG 만·6 MiB/4096px/1600만 화소/결과당 4장·화면 캡처와 `desktop.keepImages` 한 풀·저장 안 함, `image_sniff.rs`) + **다중 모니터**(`desktop_screenshot` 의 `display` 인자·마지막으로 본 모니터가 `desktop_act` 대상·구성이 바뀌면 `display-changed`, `desktop/monitors.rs`). 새 의존성 없음. **이 PC 는 모니터 1대라 실기 다중 모니터 확인은 하지 못했다(가짜 드라이버 시험만).** `RUST/source-revision.md` 참조.
- **v1.4.2 / plan/44 (2026-12-21)**: **하네스·멀티에이전트 전수 점검 결함 수정** — 새 의존성 없음. Ollama·Anthropic·Gemini 하위 에이전트가 응답 대기 한도(60초)를 요청 전체에 걸어 느린 로컬 모델이 매번 끊기던 것(S-06, 도구 루프 마감으로) · 하네스가 질문 설정 없이 `--only question` 을 성공으로 끝내던 것(S-01)·감시 한도/부분 리포트(S-02)·멀티에이전트 시나리오 `agents` 추가(66/66, `--with-daemon` 80/80)·IPC 상한 · 끝난 작업을 중지가 덮던 것(S-07)·`workers.json`/`agents.json`/별칭표 보존 상한(S-08)·의존 대기 작업이 실행 한도를 차지하던 것과 풀린 작업의 한도 초과(S-09)·하위 에이전트 느린 읽기 도구의 중지 지연(S-10) · **외부 A2A 호출은 서버당 1개 에이전트만 대응, 나머지는 바쁨 503(S-11, 사용자 결정)**. S-06 의 Ollama 스트리밍 전환·실서버 확인은 하지 않았다. `RUST/source-revision.md` 참조.
- **v1.4.1 (2026-12-21)**: **plan/43 전수 점검 결함 수정**: R-01~R-33 중 실제 결함만 수정(UTF-16 큰 파일 읽기 상한·`base_registry` 도구 누락·`RunMode` 기본값 `Run`·되돌리기 스냅샷 누락 차단·`apply_agent_merge` 실패 보고·플러그인 인라인 MCP·MCP 풀 키 확장·화면 제어 표시 고착/세션 경합(R-06·07)·설치기 상대경로·`--mode` 대소문자·하네스 G-15 실검증 등). R-04·11·13·17·24 는 결함이 아니라 적용하지 않았고 사유는 `RUST/source-revision.md`.
- **v1.4.0 (2026-12-21)**: plan/41 미적용 항목·48차 QA 발견 중 **실제 결함만** 수정 + 버전 1.4.0 — 잘못된 `mode`/`permissionMode` 값(대소문자·공백 허용, 오류에 허용값 목록)·`git push --force` 카드의 "삭제 명령" 오표기·`run.confirmCritical` 설정 노출/저장·AUTO 경고에 되돌리기 한계 명시·`desktop_act` 둘째 묶음 거부의 `ran:0` 오보·창 닫기 확인 상자의 이벤트 루프 점유·키 입력 대상 창의 권한 수준 불명 안내·difftool 경로 격리·MCP 카드 배지·첨부 부분 실패, **`config.json` MCP 서버·스킬 MCP 의 `${VAR}`/`${WORKSPACE_ROOT}` 미치환(Q-21)**·새 노트 빈 제목 줄(Q-27)·화면 제어 표시 고착(Q-34)·Esc 훅 스레드 잔존 경합(Q-35)·설치 정보 손상 시 잠금 검사 누락(Q-50)·서버 5xx 오류·"멈춘 이유: error" 원문 노출과 빈 말풍선 대기 표시·설정 오류 배너 겹침. Q-26·C#/IDE·Q-12·Q-22 등은 적용하지 않았고 사유는 `RUST/source-revision.md`.
- **v1.3.17 (2026-12-21)**: **RUN / AUTO 권한 모드 재정의(`plan/42`)** — 새 의존성 없음. **RUN = 예전 AUTO**(일반·네트워크·MCP 무승인, 삭제·민감 파일·작업공간 밖·위험 명령은 확인, `run.confirmCritical` 기본 `false`), **AUTO = 모든 권한을 묻지 않고 허용**(삭제·민감·밖 읽기/쓰기·위험 명령·네트워크·MCP·`desktop_screenshot` 동의·`desktop_act` 입력 승인 카드까지). 읽기 전용·PLAN 의 차단, `ask_user_question` 질문, `exec_gate` 는 AUTO 에서도 유지, `desktop_act` 대상 고정·Esc 중지도 유지. **기본 실행 모드가 `auto` → `run`** (이미 `auto` 를 저장한 사용자는 그대로 AUTO — 경고 문구를 "모든 권한이 승인 없이 실행"으로 바꿨다). 데스크톱 입력 카드를 시험할 때는 RUN 으로 돌린다(AUTO 는 카드를 내지 않는다). `RUST/source-revision.md` 참조.
- **v1.3.16 (2026-12-21)**: **전체 기능 점검 `plan/41` — 타당한 결함만 수정** — 새 의존성 없음. **`desktop_act` 입력 글자가 `tool-call`·`tool-error` 이벤트·훅 페이로드에 평문으로 나가던 것(P0)**·다바이트 글자를 바이트로 재서 자르던 출력 게이트·`connectCode` 래퍼 형제 키 소실·`desktop`/`ui` 설정 저장 거부·압축 뒤 복원 예산·데몬 `Ctrl+C` 상태 잔존·Anthropic 요청의 `reasoning_effort`·**`ast_grep_replace` 되돌리기 불가**·읽기 전용 모드에서 작업 생성·취소·`brain_write` 가 막히지 않던 것·**플러그인 도구가 모델 도구 목록에 없던 것**·전경 `delegate_task` 의 `depends_on` 무시·끝나지 않은 배경 위임에 중지 신호 없음·훅 `args` 의 `${CLAUDE_PLUGIN_ROOT}`·생성 이미지 재편집 거부·첨부 이미지 유실·`excel_read` 잘못된 범위 성공 처리·BOM 세션·OTEL 설정 키·밖의 없는 경로 저장 오보고·화면 동의가 상주 엔진 다음 실행에 남던 것 등. **Q-03·Q-04·Q-05·Q-38 은 코드로 확인하니 결함이 아니어서 바꾸지 않았다. Q-12·Q-22·C#/IDE 항목 등은 적용하지 않았고 사유는 `RUST/source-revision.md`.** `RUST/source-revision.md` 참조.
- **v1.3.15 (2026-12-21)**: **tool loop 반복 중단 원인 수정** — 출력 게이트가 큰 `read_file` 결과의 가운데를 잘랐는데 재읽기 캐시가 "컨텍스트에 남아 있음"(`file_unchanged`)으로 답해 모델이 같은 읽기를 되풀이하던 것. 게이트가 자르면 캐시를 퇴거하고, 봉투 안내문에 `context_restore`·`offset`/`limit` 사용법을 적었다. **`bash` 반복(HEX_TTD)은 압축 직후 재조회로 추정만 하고 확인하지 못했다. 요약 시간 제한(120초) 조정은 사용자 결정 대기.** `RUST/source-revision.md` 참조.
- **v1.3.14 (2026-12-21)**: **데스크톱 제어 재점검(`plan/40`)** — 새 의존성 없음. **물리 Esc 문이 중지 함수 패닉·정지로 영구히 닫히던 것**(`GateLease`·`catch_unwind`·30 초 회복)·**느린 앱의 토글 검증이 "사라짐"으로 오인되어 건너뛰던 것**(`StateRead`)·UIA 단일 큐 적체·**창 제목 위장**(`visible_title`)·**`harmless` 앞부분 일치가 뒤의 위험 단어를 가리던 것**(원본 opensky 와 다르게 더 묻는 쪽)·스크린샷 메모리 잔존(`release_all`)·옛 화면을 현재 화면으로 보고하던 것·부분 성공 뒤 마우스 눌림·반쪽 글자·**승인 카드 보강이 끝내 안 붙으면 거부로 답함**(`MutationObserver`)·**Esc 중지와 화면 제어 표시는 `desktop_act` 가 도는 동안만**(결정 D-C). E-09 는 확인 결과 결함 아님. **물리 Esc·UAC 관리자 창·Electron·UWP 입력은 여전히 미확인.** `RUST/source-revision.md` 참조.
- **v1.3.13 (2026-12-21)**: **데스크톱 제어 전수 점검 보강(`plan/39`)** — 새 의존성 없음. 순검정 클릭 지점에서 시작도 못 하던 것·**꺼 둔 `desktop_screenshot` 이 실행되던 것**(`execution_allowed`)·승인 카드 보강 실패 때 허용이 열려 있던 것(이제 잠금)·**컨트롤 이름 위장(폭 없는 문자·전각)으로 카드가 생략되던 것**과 **브라우저·Electron 의 정중앙 클릭 카드 생략을 끔(사용자 결정)**·글자마다 UIA 를 부르던 지연(주기로)·결과가 "변화 없음"이라 거짓 보고하던 것·Esc 훅 스레드·라벨. 관리자 창은 실측으로 권한 높은 프로세스가 `Higher` 로 이미 거부됨을 확인했고, 판정 불가 창은 안내만 남긴다. **물리 Esc·UAC 관리자 창 실입력은 여전히 미확인.** 한 턴의 둘째 `desktop_act` 거절은 적용하지 않았다. `RUST/source-revision.md` 참조.
- **v1.3.12 (2026-12-20)**: **화면 보기·입력(`desktop_screenshot`·`desktop_act`, plan_skydive P0~P2)** — Windows 데스크톱 앱 전용, 설정 `desktop.enabled` **기본 꺼짐**. 입력은 매번 승인 카드(`--yes`·신뢰·`allowForRun` 으로 건너뛰지 않음, 항상 허용 없음), 화면 전송 동의는 실행당 1회·저장 안 함, 입력한 글자는 로그·결과에 길이만, Connect Code 자기 창은 검게 가림, 물리 Esc 로 중지. IDE 브리지·CLI 터미널에서는 입력 도구 없음. 실기(계산기) 확인: 포커스 복원 결함(`SetForegroundWindow` 거절)과 가려진 인스턴스까지 칠하던 마스킹을 고쳤다. **물리 Esc·관리자 창은 실기 미확인.** **P3 완료**: 클릭 지점 컨트롤 이름·역할·토글 상태를 UI Automation 으로 읽는다(`windows` crate 0.62, 읽기 전용 — 칸 내용 미접근, 이름은 `desktop.shareControlNames` 를 켜야 모델에 감). 읽을 수 있는 일반 버튼 정중앙 클릭은 `matters` 에서 카드 없이 실행, 토글은 클릭 뒤 상태 검증(`uncertain`). 배경 창을 조작할 때 승인 뒤 활성화 효과 때문에 `target-changed` 가 나던 결함을 고쳤다(`inactive` 대상만 신원 확인 뒤 기준 화면 갱신). **새 의존성이라 1.4.0 으로 올릴지는 사용자 결정 대기.** 실기 미확인: 물리 Esc·관리자 창·실제 앱 토글/삭제 버튼. 다음은 P4(UIA Invoke·컨트롤 지도) — 요청이 있을 때만. `RUST/source-revision.md` 참조.
- **v1.2.30 (2026-12-11)**: **에이전트 설정은 프로그램 공용 하나** — 저장은 `<데이터 루트>/agents_config.json`(어느 작업 폴더에서 저장해도 전체 적용), 읽기는 공용 → 기본값. **1.3.4 부터 작업 폴더의 파일은 읽지 않는다**(지우지는 않는다). 공용 설정은 승인 대상이 아니다. **스킬·플러그인·애드온·애드온 등록 목록·공용 `hooks.json` 도 공용 데이터 루트 하나**(`storage::settings_root`) — 작업 폴더의 옛 것은 처음 한 번 비파괴 병합(원본 유지, 폴더의 옛 훅은 계속 승인 대상). **단 작업 폴더 `.connect-code/` 에서 온 항목은 보안상 병합하지 않고 한 번 알린다.** 새 코드는 스킬·플러그인·애드온 경로를 `storage::root` 가 아니라 `settings_root` 로 조립한다. `RUST/source-revision.md` 참조.
- **v1.2.29 (2026-12-11)**: 멀티에이전트·A2A 전수 점검(`plan/17`) 결함 수정 — A2A 서버가 느린 핸들러에 막히거나 수락 오류로 죽지 않음·**자기 서버를 가리키는 원격 에이전트의 무한 재귀 차단**(`X-Connect-A2A-Hops`)·`tasks/cancel`/`returnImmediately` 실동작·**A2A 사용 스위치(에이전트별·전역)가 실제로 꺼짐**·원격 실패 사유 전달·폴링 마감=호출 제한·재시도는 일시 오류만·**v0.3/v1.0 방언 협상**(Agent Card `protocolVersion`, 카드 없으면 예전 요청 그대로)·카드 `streaming:false`·원격 결과의 머리말 위조 무력화·`delegate_task` 의 `depends_on` 실제 대기와 없는 `agent_id` 오류·`tasks/list` 페이지. **실제 외부 A2A 서버와의 통신은 확인하지 않았다(모의 서버만).** `RUST/source-revision.md` 참조.
- **v1.2.28 (2026-12-11)**: 스킬·MCP 전수 점검(`plan/16`) 결함 수정 — Windows 에서 `npx` 같은 `.cmd` 서버가 실행되지 않던 것(PATH 탐색)·서버 stderr 마지막 줄을 실패 사유에 포함·연결 실패/중도 종료 서버 자동 재연결(후퇴 간격)·스킬 HTTP MCP 의 `initialize`/`tools/list`/세션 헤더·주소 고정(SSRF)·스킬 `mcp:` 블록의 `env`/`headers`/`cwd`(승인 지문 포함)·들여쓴 머리말 키 오인·본문 없는 스킬 안내 본문·불러오지 못한 스킬 표시·번들 스킬 추출 실패 기억 해소. **일반 MCP HTTP 는 로컬 주소만 허용(원격 https 는 사용자 결정으로 열지 않았다).** `RUST/source-revision.md` 참조.
- **v1.2.27 (2026-12-10)**: 전수 점검 두 건 — 서브 에이전트(`plan/14`: 12턴 한도에서 빈 성공 → 마무리 턴 뒤 실패, SSE 오류 본문 전달, 패닉 하위 에이전트 실패 처리, 로컬 A2A 서버의 메인 에이전트 에코 거절, 고유 A2A 작업 id·로그 회전, 편집 중 설정으로 Card 탐색 등)와 **하네스**(`plan/15`: 종료 코드=실패 수·감시 스레드 124·입력 검증 2, 실행별 조종 파일, 조종 기록은 엔진 `control::*` 사용, WebView2 데이터 폴더를 임시 폴더로, 거부 시나리오·도구 실행 확인 추가 → **58/58**, 질문 없이 47). 제품 쪽: 데스크톱 `write_abort` 가 엔진 원자 기록기를 쓴다(중지 요청 유실 경로 차단) · 서버 주소가 `stub://` 이면 stderr 경고 한 줄. `RUST/source-revision.md` 참조.
- **v1.2.26 (2026-12-10)**: 로컬 A2A 에이전트의 "Card 탐색" 이 끝점 주소가 비어 있다며 `A2A endpoint URL is empty.`(0ms)로 실패하던 결함 수정 — 로컬 에이전트는 끝점이 비는 게 정상이라 설정에서 합성한 AgentCard 를 돌려준다(`agent_manager::discover_local_agent_card`). 원격(`a2a_remote`) 에이전트의 빈 끝점은 그대로 오류. `RUST/source-revision.md` 참조.
- **v1.2.25 (2026-12-10)**: 서버 칸을 비워 둔 메인 에이전트의 연결 점검(`agents test`·`a2a-verify`·데스크톱 "연결 테스트")이 `Unreachable: builder error` 로 실패하던 결함 수정 — 점검 경로가 빈 주소를 앱 서버로 대체하지 않아 `"/models"` 상대 주소로 요청을 만들던 것(`AgentServerConfig::with_app_server_if_unset`). 서버 점검이 실패하면 "A2A Card ready" 를 붙이지 않는다. 서브 에이전트 실행 경로는 영향이 없었고 실제 모델(Qwen4-35B-A3B)로 AUTO·ALWAYS_ON 위임 정상 확인. `RUST/source-revision.md` 참조.
- **v1.2.24 (2026-12-10)**: 전수 점검 `plan/13` 결함 수정 — 반복 한도 마무리 안내가 대화에 남던 것(N-1)·경고 중복(N-2)·`.connect-code` 이관 경합과 무제한 복사(N-3, 상한 5,000개·256MB)·탐색기 삭제가 IPC 워커를 붙잡아 중지가 멈추던 것(N-4)·사용자 폴더 상태 파일의 민감 경로 보호(N-5)·상속 에이전트 목록 표시(N-6). 멀티에이전트 실행을 모의 서버로 점검(ALWAYS_ON·AUTO·상속·별도 서버 모두 정상). **에이전트 관리 창이 메인 서버를 저장 시점의 앱 서버로 고정하던 것(N-10)도 수정 — 앱 기본값과 같으면 비워 저장해 앱 서버를 따른다(이전에 고정 저장된 설정은 그대로 고정).** 시험은 전역 `CONNECT_CODE_DATA_DIR` 을 바꾸지 않는다(`session::TestRootGuard`). `RUST/source-revision.md` 참조.
- **v1.2.23 (2026-12-10)**: 스킬 에이전트 19종 기본 탑재(`skill_agents.rs` — 번들 스킬마다 하위 에이전트 + 스킬별 temperature·top_p·**top_k**·max_tokens·context_window, 마스터 스위치는 꺼진 채라 켜야 호출) · **서버 상속**(`inherit_main` — 기본은 메인 에이전트와 같은 서버, 서버 탭 체크를 끄면 따로 지정) · **반복 한도 개선**: 한도에서 아무 정리 없이 "오류"로 끊기고 이어 가기도 내용 없는 "계속"이라 처음부터 다시 훑던 것을, 한도에 닿으면 도구 없는 마무리 턴으로 진행 상황을 정리하고 "일시 중지" 카드로 보이며 이어 가기가 그 정리에서 시작하도록 고쳤다(`runtime.wrapUpAtIterationLimit`). 기본 한도 198 은 그대로. `RUST/source-revision.md` 참조.
- **v1.2.22 (2026-12-10)**: 설정·상태 파일을 **사용자 폴더 한 곳**으로(`plan/12`) — `storage::root` 가 작업 폴더의 `.connect-code/` 대신 `<데이터 루트>/workspaces/<slug>-<key>/` 를 돌려주고, 에이전트 설정·애드온 등록·훅·스킬·플러그인·brain·되돌리기·워크트리가 모두 거기로 모였다. 기존 `.connect-code/` 는 한 번 복사(원본 유지). 워크트리는 `workspace.json` 으로 원래 프로젝트를 찾는다. **데스크톱 시험은 `CONNECT_CODE_DATA_DIR` 을 바꾸지 않는다(저장 위치가 그 루트에 달려 있어 동시에 도는 시험이 흔들린다).** `RUST/source-revision.md` 참조.
- **v1.2.21 (2026-12-09)**: 전수 점검(`plan/11`) 결함 구현 — **저장 실패를 성공으로 보이던 것**(API 키 저장, `brain_save`, 손상된 brain·goal·journal 파일을 빈 값으로 읽어 덮어쓰던 것 → `storage::read_json_or_backup`/`save_json_atomic`), **시간 제한 없는 git**(되돌리기 스냅샷·워크트리 → `safe_git::GIT_QUICK_TIMEOUT`/`GIT_HEAVY_TIMEOUT`, 초과하면 기존 폴백), trust·undo 저장 실패 경고, **실행 로그 보존 연결**(`run_start` 가 `run-*.jsonl` 만 100개까지 정리 — 사용자 승인; 이력 파일은 2000건 상한), 도달 불가 워크플로 스텁·죽은 IPC 핸들러 정리(`NOT_CALLED_BY_RENDERER` 등재 시험), 폴더 변경·MCP 승인 확인 창이 IPC 워커를 붙잡던 것·설치기 폴더 찾기 창 정지. **남은 것: `image_generate`·플러그인 분리 실행(파일 쓰기라 보류), macOS/Linux 폴더 선택 창.** `RUST/source-revision.md` 참조.
- **v1.2.20 (2026-12-09)**: 전체 기능 잔여 결함 점검(`plan/10`) 구현 — 중지·대기(위임 중지 뒤 짝 없는 호출·`/new`·느린 읽기 도구·터미널 승인 대기·git 무기한 대기), **`config.json` 명시 값이 `.env` 보다 앞선다**(M-4), 터미널에서 직접 실행한 `run` 은 승인 카드를 그 터미널에서 받는다(M-3), 이미지 생성·텔레그램 인증 헤더, `apply_agent_merge` 가 병합 0건일 때 `ok:false`, **`brain_save` 컴파일 결과에서 본문이 사라지던 것**, SmartRouter(`lightModel` 은 첫 호출만 도구 0 으로 라우팅), 데스크톱·설치기·VS Code 브리지 소결함. **남은 것: H-3 확인 대화 상자의 IPC 스레드 점유, VS2022 `DesktopBridge.cs` 변경은 재빌드·검증 안 함(요청 시에만).** `RUST/source-revision.md` 참조.
- **v1.2.19 (2026-12-09)**: 무언정지 기능 점검 개선(`plan/09`) — 영원히 멈추는 경로는 없었고(대기 한도·중지 정상), **기다리는 동안 보이는 것이 없던 것**을 10초 간격 "NN초 경과" 카드(표시 전용, `ui.waitHeartbeat`)와 승인 카드 남은 시간으로 보완, `todo_write` 목록 덮어쓰기·빈 bash·빈 질문 답·CLI EDIT 자동 허용(안내만)의 조용한 오동작 정리, 계획 확인 카드 등 한국어 고정 문구, **쓸 수 없는 도구(lsp·ast-grep·웹 검색)를 모델에서 숨김**(`tools.exposeUnavailable=true` 로 복원), 읽히지 않는 설정 20개를 편집기에서 숨김(`inert` — 새 죽은 설정은 시험이 막는다), 호출 없는 엔진 모듈 4개 삭제. 이어 쓰기가 끊긴 줄을 다시 써도 실시간 출력에 중복이 없다(`OverlapHold`). **대기 한도 값은 바꾸지 않았다. 도구 목록을 바꾼 요청은 실서버(8000)로 확인했다.** `RUST/source-revision.md` 참조.
- **v1.2.18 (2026-12-08)**: 44차 남은 항목 점검 — 지시 없는 하위 에이전트 위임이 성공 처리되던 것, git 이 아닌 큰 폴더의 첫 셸 명령 지연(45~57초 → 9초), 영문 UI 되돌리기 사유. **VS2022 화면 검증은 사용자가 요청할 때만 한다.** `RUST/source-revision.md` 참조.
- **v1.2.17 (2026-12-08)**: 실서버(Qwen4-35B-A3B)에서 데스크톱의 모든 요청이 500(`reasoning_effort: medium` 거부) — 추론 강도 규칙 확정(**사용자 지정: 자동=high, 최고=xhigh, 미설정=off, 거부 시 low → off**). `build.ps1` 의 `dist\webview` 중첩 수정. **모의 서버는 서버별 템플릿 제약을 통과시키므로, 요청 필드를 바꾸면 실서버로 한 번 확인한다.** `RUST/source-revision.md` 참조.
- **v1.2.16 (2026-12-08)**: 43차 재점검 — git 저장소의 셸 지연(앱 원인: git 래퍼 경유 + 명령당 git 9회 → 직접 실행 4회, 12.7초 → 3.3초), `| Select-Object -First` 의 `exit -1`, 스트림 재시도 때 부분 답 중복, 영문 UI 잔존 한국어. **git 은 `safe_git.rs` 로만 부르고, 사용자 요청 경로에 git 호출을 늘릴 때는 프로세스 수를 센다. 모의 서버의 "n번만 끊기" 횟수는 누적되므로 재실행 전에 재시작한다.** `RUST/source-revision.md` 참조.
- **v1.2.15 (2026-12-08)**: 42차 QA 결함 5건 — 한국어 Windows 에서 파이썬 출력이 `>`·파이프를 거치면 한글이 깨져 저장(S1, 셸·터미널에 `PYTHONIOENCODING=utf-8`), 도구를 부르기 전에 말을 한 답이 한 번 더 표시(S2), `Write-Error` 때 래퍼 스크립트가 stderr 에 섞임, 영문 UI 진행·오류 문구 한국어, 이어 쓴 답이 다시 열면 말풍선 분리. `| Select-Object -First` 의 `exit -1` 은 미수정(결정 필요). **대화 루프·화면을 시험할 때는 도구 호출 앞에 글을 내는 대본을 반드시 포함한다.** `RUST/source-revision.md` 참조.
- **v1.2.14 (2026-12-08)**: 39차 사용자 관점 QA 결함 9건 — 승인 카드 메모를 모델에 전달(거부: 도구 결과, 허용: `[User note attached to tool approval]` user 메시지, S2), 복원 대화의 엔진 내부 메시지 숨김, 중지 뒤 `/undo` 헛돎, 설정 저장 실패 시 잘못된 칸으로 이동, 영문 UI 엔진 문구 한국어 잔존(상주 엔진이 설정 재로드 때 언어 재적용 포함), 손상 설정 배너 중복, 비정상 종료 후 끝나지 않은 턴에 "[중단됨]" 안내, 마크다운 표 테두리, 새 파일 금지 문자 안내. 보고서의 BUG-004·009 일부는 오보로 정정. `RUST/source-revision.md` 참조.
- **v1.2.13 (2026-12-08)**: 38차 QA 후속 UX 3건 개선(`UX-002` 대화 복원·제목·검색·Markdown 내보내기에서 `[Sub-Agent Pre-Process Results]`·`<system-reminder>` 숨김 및 LLM 컨텍스트 보존, `UX-001` 설정 편집기 `전체 설정 저장` 성공 시 자동 닫힘, `UX-005` 내장 터미널 `#connectEnhTermResizer` 드래그·키보드 높이 조절 및 영속화) + Unix 시크릿(`create_new`+`fchmod 0o600`)·MCP 호스트 UDS(`0o700` 부모 폴더 선잠금 + fail-closed `0o600`) 권한 하드닝 + 실 로컬 LLM(`127.0.0.1:8000/v1`) 다중 턴 코딩·도구·GUI·`--bridge vscode|vs2022`·OS 드래그앤드롭·Win32 `#32770` 파일 대화상자 실검증 완료. `RUST/source-revision.md` 참조.
- **v1.2.12 (2026-12-08)**: 38차 자율 블랙박스 QA 결함 4건 — 슬래시/파일 자동완성 `Enter` 가로채기로 인한 상단 `실행 중` 배지 유휴 고착·영문 미갱신·단독 슬래시 명령(`/status`·`/compact`·`/undo`·`/redo`) 2회 `Enter` 강제(S2), `connect-desktop` `--version`·미지원 플래그 무시 후 GUI 실행(S3), 모달 열림 중 `Ctrl+K` 등 전역 단축키 중첩(S3), 한국어 UI 잔존 영어 상태(`#queueChip`·에이전트 카드·알림 부제·`/rename`·Diff·커맨드 팔레트 설명, S3). `RUST/source-revision.md` 참조.
- **v1.2.11 (2026-12-08)**: 37차 공격적 QA 결함 10건 — 실행 중 바꾼 설정·모델이 다음 실행에 적용되지 않던 결함(S2), 같은 폴더 두 창 경고, `--daemon` 실행 중 종료 요청 소실, 에이전트 패널 누수(Chromium 비밀번호 칸 안내가 원인), 되돌리기 경고 중복, 영어 문구, 느린 응답 경고, 새 파일 이름 안내, 깨진 도구 인자 재시도, JSON 실패 요약의 사유. `RUST/source-revision.md` 참조.
- **v1.2.10 (2026-12-08)**: 36차 사용자 관점 QA 결함 6건(쉬는 daemon 중지로 종료 · 429 재시도 "n/3" 표시 · 연결 칩 주소 · 되돌리기 거부 문구 · 터미널 거절 문구 · 손상 세션 백업 2개)과 화면 문구 한국어화(카드 제목 · "Output:" · "중지됨" 카드 · 사용량 카드 숨김). `RUST/source-revision.md` 참조.
- **v1.2.9 (2026-12-07)**: 승인한 폴더 밖 쓰기의 되돌리기 복구(공용 데이터 폴더의 지문으로 확인), MCP 접속 중 중지, 없는 MCP 도구·`web_fetch` 안내. `RUST/source-revision.md` 참조.
- **v1.2.8 (2026-12-07)**: MCP 서버는 PC 의 환경 변수를 물려받는다(1.2.6 의 격리를 사용자 결정으로 원복 — 다시 넣지 않는다). "항상 허용" 저장 위치와 훅 지문 강화는 유지. `RUST/source-revision.md` 참조.
- **v1.2.7 (2026-12-07)**: 1.2.6 에서 막힌 기능 7건 복구(리다이렉트·에이전트 승인·사용자 스킬·큰 엑셀 등)와 QA 결함 6건(MCP 편집 화면, `connect-desktop <폴더>` 등). `RUST/source-revision.md` 참조.
- **v1.2.6 (2026-12-07)**: 보안 취약점·무언정지·MCP·A2A 종합 개선 패키지 A~F 적용(작업공간·시크릿·SSRF·셸·MCP·A2A·WebView·래퍼·설치기 강화, `require_token` 기본 활성화). `RUST/source-revision.md` 참조.
- **v1.2.5 (2026-12-07)**: daemon 이 중지 직후 종료되던 결함, 실패한 MCP 서버 재연결. `RUST/source-revision.md` 참조.
- **v1.2.4 (2026-12-07)**: MCP 서버 재시작, CLI·daemon 의 서브 에이전트 중지, 최대 병렬, MCP 바인딩 알림, 에이전트 카드 수정. AUTO 모드의 주황색 경고 배너 제거(사용자 지시 — 다시 넣지 않는다). `RUST/source-revision.md` 참조.
- **v1.2.2 (2026-12-07)**: 1.2.1 QA 개선(`/status`·`excel_read` 첫 시트·`doctor` 안내)과 VS2022 확장 GUID 충돌 수정. `RUST/source-revision.md` 참조.
- **v1.2.0 (2026-12-07)**: VS Code·VS2022 가 데스크톱 호스트를 브리지(`connect-desktop --bridge`)로 써 같은 화면·기능을 갖는다. **데스크톱에 기능을 넣으면 두 IDE 에도 나온다 — IDE 확장에 따로 구현하지 않는다.**
- **v1.1.25 (2026-12-07)**: 실모델 검증에서 `delegate_task` 로 새던 하위 에이전트 호출과 60초 전체 타임아웃 수정. `RUST/source-revision.md` 참조.
- **v1.1.24 (2026-12-07)**: 파일 탐색기 폴더 단위 표시, 서브 에이전트(키 이어받기·빈 답·이미지·한글 깨짐) 수정, 실행 현황 창, VRAM 감지·순차 큐 제거. `RUST/source-revision.md` 참조.
- **v1.1.23 (2026-12-07) 35차 사용자 관점 QA 수정**: 한글 셸 명령 패닉(BUG-001)·쓰기/편집 도구의 조용한 파일 손상(002~004)·압축 후 대화 소실(005)·VS2022 화면(006) 등 54건 수정, 독립 검토 지적 10건 반영. 미수정·결정 사항(016·024·043 일부·049 등)과 동작 변화는 `RUST/source-revision.md` 1.1.22 항목, 항목별 상태는 `Report/QA-종합-2026-12-07-사용자관점-35차.md` 말미 참조. 엔진 lib 1,192/1,193(부하 의존 시험 1건 단독 통과) · 하네스 46/46.
- **explan 기준 실행 대상 14건 구현 완료 (2026-11-16, p2~p16)**: 부분구현 8 + 미구현 6 — 각 항목의 원본 규칙 구현 + 실행 경로 배선. 상세 이력은 `RUST/source-revision.md` 2026-11-16 항목, 인벤토리는 `Report/QA-비교-2026-11-16-explan-실제구현.gaps.md`. 최종 실측: build EXIT=0 · engine 653 lib + 통합 14 스위트 0 실패 · 하네스 46/46 ALL PASS. **잔여 1건 = p3(G-02)** — 아래 "미수령" 항목 그대로. 백로그 14건은 계획 phase 수를 넘겨 미실행 (잔여 사유는 인벤토리 §C).
- **G-04 (2026-11-16, p5) skill_mcp_* 3종 배선**: 도구 스펙+디스패치 등록 (48→51종). `SkillRecord.mcp` 필드 + frontmatter `mcp:` 블록 파서(`parse_mcp_block` — name 없으면 mcp 만 버림, args 인라인 JSON/YAML 리스트 둘 다), `SkillMcpManager::from_skill_index`/`sync_from_index`(매니저 생명주기 보존 — 원본은 생성자에서 SkillIndex 를 받는다), 호출 경로에서 shared_manager. start 는 stdio 는 실제 spawn, http 는 SSRF 검증만 (원본 그대로). 테스트 3건 (mcp 블록 파싱 / index→manager 파이프라인 / 도구 3종 디스패치 실경로). engine 613 lib + 통합 13 스위트 0 실패, 하네스 46/46.
- **G-03 (2026-11-16, p4) apply_agent_merge 배선**: 스펙+디스패치 등록, `merge_order`(의존 순서), 원본 `applyAgentBranchMerges` 규칙(저장소 확인 → ref 검증 → merge → 충돌 시 abort → merged/failed/missing), 게이트 거절은 skipped·blocked:true. `ParallelAgentTaskStore::load`(agents.json) 추가. 테스트 4건.
- **p3 G-02 (2026-12-22 정정)**: 당시에는 호출자가 0건이었으나 지금은 `agent.rs` 가 `ContextInjectionHook`(파일 도구 경로의 AGENTS.md 중복 주입 방지)·`MemoryContextHook::inject` 를 호출한다. **`SafeFetch` 만 호출처가 없다**(`plan/29` Q-02 — 호출처가 생기면 스레드 안에서 쓰도록 이미 고쳐 둠).

- **G-01 (2026-11-16, p2) SkillIndex 를 명세 규칙으로**: `SkillIndex.search_input`(이름×3/설명×2/본문×1 가중치 정렬, 이름 전용 기본 1·그 외 5, 이름 정확 일치 1건일 때만 전체 본문·그 외 4KB 발췌) + `add_promoted_generated`(promoted 만, 기존 스킬 우선) 구현, `tools.rs::skill_lookup` 의 하드코딩 빈 응답을 실제 로더 경로(워크스페이스 SKILL.md + generated)로 교체. 테스트 4건. engine 606 lib + 통합 13 스위트 0 실패, 하네스 46/46. 인벤토리: `Report/QA-비교-2026-11-16-explan-실제구현.gaps.md`

- **Phase 13 블랙박스 QA 잔여 (CLI 규약 · 비대화형 · 인코딩) — 2026-11-15 밤 (미릴리스, v1.7.12 위)**: 파서를 원본 규약으로 — 모르는 플래그·잘못된 값은 exit 2, `--help`/`--version`/`help <cmd>`/`--strict`(BUG-012·016). `--yes` 반영(non-critical 즉시 통과, BUG-010). tty에서 답 stdout / 진행 stderr 분리. `goal.rs::run` 결과에 `ok` 키(BUG-018). `read_file` BOM 디코딩(BUG-011). `streaming_sse.rs` 에 system 위치 검사(500) 회귀 시험 추가 — stub 은 이 결함을 통과시킨다. engine 596 lib + 통합 13 스위트 0 실패, 하네스 46/46.
- **Phase 15 (v1.7.12) AUTO 모드 확인 규칙 (2026-11-16 사용자 결정)**: `auto` 는 유지하되 **삭제 명령과 작업공간 밖 쓰기는 항상 묻는다**(`permissions.rs::confirmation_reason`, trust 규칙으로도 건너뛰지 않음). `dangerFullAccess` · `--yes` 는 통과. 아래 항목들의 "기본 AUTO 모드의 무승인 삭제 미결정" 은 이로써 해소. engine 601 lib + desktop 25 + 통합 13개 스위트 0 실패, 하네스 46/46, 실제 모델 실측 포함.
- **Phase 14 (v1.7.11) 데스크톱 설정 편집 · 세션 전환**: 설정 편집 모달은 `RUST/desktop/src/overlay.js`(Desktop 전용 덧씌움 — 공용 `webview/` 자산은 고치지 않는다). 세션 파일에 `active` 가 생겼고 `ui-session new|load` 가 실제로 대화를 바꾼다(`session.rs`). 내보내기 · VIM 동작, 프로필 · 스킬 · 음성 · 설정 가져오기는 미지원 안내. engine 599 lib + desktop 25 + 통합 13개 스위트 0 실패, 하네스 46/46. 아래 Phase 12 의 "남은 것" 중 설정 편집 · 세션 목록은 해소, **기본 AUTO 모드의 무승인 삭제는 미결정**.
- **Phase 12 (v1.7.10) 실제 모델 QA 결함 수정 + 원본 화면 배선**: 다중 턴 실패(system 중복) · journal 2배 증가 · 폴더 간 세션 공유 · 오류 사유 소실 · `toolEnd` 계약 불일치 수정. 공용 화면은 **원본 자산**(`page_html()` 인라인)으로 전환 — 아래 "② 인라인 정본화" 기록은 그 이전 결정이다. engine 592 lib + desktop 21 + 통합 13개 스위트 0 실패, 하네스 46/46. **stub 만으로는 이 결함들이 드러나지 않는다** — 대화 루프를 바꾸면 `engine/tests/strict_template_server.rs` 를 함께 돌린다. 남은 것: 데스크톱 설정 편집 · 세션 목록 화면, 기본 AUTO 모드의 무승인 삭제. 보고서: `Report/QA-종합-2026-11-15-블랙박스-실모델.md`
- **Phase 0 대화 루프 5종 완료**: L-03 스트리밍 SSE 파싱(가짜 SSE 서버 4항목 + abort 1초) · L-05 p16_admission 배선(조종 분류 통일) · L-13 모드별 도구 노출(readOnly 트림) · L-14 생성 파라미터(top_p/top_k/reasoning_effort 실제 HTTP 요청) · L-15 /plan-execute 목적 전달. **발견·수정 결함 2건**: save_history 가 system 메시지 포함해 세서 user 메시지 유실, ControlDrain::None 이 큐에 남은 후속 프롬프트 버림.
- **Phase 2 ② 인라인 정본화 확정**: 원본 자산 배선(①) 착수 전제 실측에서 main.js 요구 DOM ID 27개 중 16개 결손 확인 → 하네스 46개 전멸 예상. 계획서 되돌림 기준(40개 미만)이 착수 전에 충족 → 재질문 → 사용자 선택으로 **② 인라인 정본화 유지** 확정.
- **Phase 3-A 데스크톱 5종 완료**: D-03 엔진 1개 유지(실행 중 프롬프트는 조종 inbox queue) · D-08 작업 폴더 선택(설정 파일 workspace 키 최우선 + 최근 5개) · D-09 설정 화면 확장(settings:save + schema 열거 검증 + API 키 SecretStore) · D-12 Home/Code/Cowork 가짜 탭 제거 · D-13 EngineHost 재사용. **데스크톱 창 GUI 실측 1회** — 창 실측 성공(Connect Code·814×598·고유색 147~239종), desktop/harness 동일 구성 SHA256 확인.
- **Phase 4 미배선 4개 묶음 완료**: ① 컨텍스트 게이트(p9/p11/p17/p18/compact_quality 배선, contextWindow 이벤트) · ② 도구 정규화(provider.rs::normalize_turn, tool_name/text_tool_call) · ③ 설정(env_vars/schema/workspace_guard 배선) · ④ 되돌리기(undo.rs + /undo·/redo slash). **미배선 33 → 19**.
- **결정 5**: dist/vscode · dist/vs2022 가짜 VSIX 삭제.
- **테스트**: engine 591 lib + desktop 11 + 통합 12개 스위트 전부 통과(0 실패). 하네스 46/46 ALL PASS (중지 604ms).
- **자세한 변경 이력**: `RUST/source-revision.md` Phase 11 참조

- **Phase 9 종합 QA (블랙박스) — 엔진 결함 3건 발견·수정**: BUG-001(세션 파일이 배열이면 엔진 패닉, exit 101) · BUG-002("Allow Once"가 `trust.json` 에 영구 저장 → 이후 bash 무승인 실행) · BUG-003(`ask_user_question` 이 질문 카드 대신 승인 카드). 회귀 시험 3개. 보고서: `Report/QA-종합-2026-11-14.md`
- **데스크톱 디스패처 추가**: 승인·질문 응답 → 조종 파일, `init`·`modelsList` 전송, 엔진 stderr → warning 카드, 엔진 자식 핸들 유지. 단위 시험 6개. **데스크톱 창 GUI 실측은 미검증**
- **Phase 10 G-등급 UI 결함 구현**: G-03 마크다운 렌더 · G-07 원형 게이지 · G-09 Allow Always · G-10 질문 자유입력·카운트다운 · G-11 도구 카드 셸 출력·접기 · G-12 진행 이벤트 수용 · G-14 설정 모달(민감 키 숨김) · G-15 카드 상한 · G-17 접근성 · G-08 파일 첨부. **G-06 Think 모드는 의도적 보류**(엔진 provider 에 reasoning 경로 0건 → 넣으면 죽은 버튼)
- **엔진 결함 2건 추가 수정**: `make_permission_request` 의 `cannotRemember` 가 항상 `true` 라 Allow Always 가 영구 미표시 → `critical` 로 수정. `trust.rs` 매칭이 완전 일치만 봐서 Allow Always 가 사실상 무력("되는 것처럼 보이는 죽은 버튼") → 원본 `TrustStore.matches` 규칙(경로 없는 규칙 = "이 작업공간에서 이 도구")으로 정밀화. 실측: allowAlways → trust 기록 → 2차 실행 카드 0건, critical 은 규칙 있어도 재요구
- **하네스 46/46 ALL PASS** (6시나리오 + 렌더 검사 5종, `dist/` 산출물 자체로 실행 확인). 과거 "잔여 2건은 엔진 결함 아님" 기록은 오류였고 실체가 위 BUG-002·003
- **테스트 커버리지**: engine 585 lib + desktop 9 + 통합 스위트 (0 실패)
- **§15 이전 판(2026-11-13)의 "29개 부분구현 항목 전체 구현 완료" 표기 주의**: 외부 의존 항목(캘린더·텔레그램·OAuth·OTLP·gRPC·플러그인·Cowork 이미지)은 스텁이며, 미배선 모듈 36종(약 10,000줄)은 단위 시험만 실행된다. 상세는 `plan/정리.md §6` §5.2
- **자세한 변경 이력**: `RUST/source-revision.md` 참조