# Windows standalone worker와 실제 모델 호출 호환성 — Plan 176

`setHostCliWorker`는 신뢰된 호스트가 부팅 시 CLI와 Node 절대 경로를 등록하는 통로다. workspace 설정에서 호출하지 않으며 cwd를 탐색하지 않는다. `resolveCliPath`는 명시 환경변수 → 등록 경로 → CLI 자신의 argv 순서다. 별도 Node가 없는 Electron에서도 worker를 실행하며 fuses를 완화하지 않는다.

`initializeBundledCliWorker`는 Windows x64에서 schema/version/platform/arch와 고정 세 파일의 실제 경로·일반 파일 여부·SHA256을 확인한다. 실패하면 등록을 지우고 `unavailable`만 돌려준다. 일반 채팅은 영향을 받지 않는다. 이것은 코드서명의 대체가 아니라 누락/배포 드리프트 검증이다.

`build-cli-worker.mjs`는 로컬 esbuild로 CLI를 단일 CJS로 묶고 기존 공식 Node 준비 스크립트의 체크섬 확인 런타임과 라이선스를 복사한다. Forge가 `resources/worker`로 복사하고 ASAR의 중복 파일은 제외한다. worker 엔트리는 자기 Node 디렉터리만 PATH 앞에 추가하며 기존 PATH를 보존한다.

`runCliWorker`는 비대화형 실행의 stdin에 즉시 EOF를 보낸다. 완료한 CLI가 열린 Windows pipe 때문에 살아 있어 부모가 무한 대기하던 실측 결함의 원인 수정이다. 취소·worker 생존 감시·프로세스 트리 종료는 기존 경로를 쓴다.

`cliWorkerLifecycle`은 `CONNECT_CODE_WORKER_API_KEY_REF`로 선택한 부모의 참조를 자식에게 전달한다. `CliSettings.buildCliSettings`는 `CONNECT_CODE_WORKER_INSTANCE_ID`가 있는 one-off 실행에서만 이 참조를 사용한다. 전용 참조를 버리면 CLI가 공용 키를 찾으면서 401을 내거나 다른 계정 키를 잘못 전송했다. 키가 없는 전용 프로필도 참조를 유지해 전역 fallback을 차단한다. 실제 키는 이름과 함께 argv/설정 파일에 쓰지 않는다. 일반 CLI와 주소 변경의 기존 비밀 상속 정책은 보존한다. `test/qa176-worker-auth.test.ts`의 실제 HTTP/CLI 테스트가 전용/공용/누락 및 외부 전역 더미 키 격리를 검증한다.

`parseXmlTextToolCall`은 실제 Qwen 함수/파라미터 표기를 인식한다. 허용 목록 외 도구, 완결되지 않은 함수, 중복 키, prototype 키, 해석하지 않은 여분 텍스트는 거절한다. 내용은 코드로 실행하지 않고 기존 permission/schema 검증으로 전달한다. 기존 JSON/parameter-name 표기는 보존한다.

`scanXmlParameters`는 두 XML 표기를 단일 순방향 스캔으로 읽는다. 닫는 태그가 없으면 즉시 거절/기존 완결 파라미터까지만 반환하며, 매 시작 태그에서 남은 전체 문자열을 다시 검색하지 않는다. 원문 인덱스로 대소문자 무관 태그를 찾아 Unicode 대소문자 확장으로 본문이 바뀌지 않는다. `test/heavy/qa176-qwen-markup.test.ts`는 별도 프로세스의 5초 상한에서 1.4~1.6MiB의 잘못된 두 표기와 큰 공백을 시험한다.

`ConversationRuntime.run`의 `inferredToolChoiceSatisfied`는 요청마다 새로 시작한다. 프롬프트에서 추정한 도구 사용 요건은 성공한 실제 도구 결과로 한 번 충족하며 이후 정상 최종 답변을 버리지 않는다. 명시 required/named 계약은 기존 `explicitToolChoiceSatisfied`로 별도 검증하고, 실제 무도구 요청의 최초 복구는 유지한다. `qa176-workspace-final-answer.test.ts`는 정상 도구→답변, 무도구→복구→도구→답변, 다음 요청으로 상태가 새지 않는 경우를 시험한다. base-gates/Plan119/127/forced-tool-runaway와 함께 220개 집중 회귀를 실행했다.

검증: `bundled-cli-worker.test.ts`(정상/손상/구버전/누락/지원 플랫폼/override), 기존 untrusted-cwd/code-capabilities, `qa176-worker-stdin.test.ts`(실제 stdin EOF 프로세스), `toolCallBridge.test.ts`(실제 서버 표기와 거절), `Report/qa176/worker.spec.ts`(실제 Electron→utility agent→standalone Node→CLI→파일 — 2026-10-29 저장소 시험 `desktop/test/e2e/worker-bundled-cli.spec.ts` 로 옮김. ConPTY 정리 · restart lease 재시도도 `terminal-conpty-cleanup.spec.ts` · `restart-lease-retry.spec.ts` 로 옮겼고 격리 홈 `isolatedHome` 을 쓴다. `TERMINAL_CONPTY_ADAPTER_UNAVAILABLE` 분기는 `desktop/test/unit/terminal-conpty-adapter.test.ts`. real-coding 은 실모델 의존이라 저장소 밖에 남는다), `real-coding.spec.ts`(인증 실제 모델→수정 파일→독립 회귀 assertion). 전체/설치/패키지 결과는 Debug QA176 기록을 참조한다.

`createConsoleProcessEnumerator(entry, logger)`는 터미널 종료 시 Electron utility helper를 실행한다. node-pty의 `child_process.fork(process.execPath)`는 RunAsNode fuse가 꺼진 앱에서 별도 GUI를 띄웠다. helper는 main과 같은 Electron ABI로 `conpty_console_list.node`를 읽어 콘솔 PID만 반환한다. 반환 PID 타입/상한/중복을 검사하고 5초/exit/start failure를 경계로 helper를 정리하며 기존 shell PID fallback을 유지한다. 환경은 기존 terminal OS 허용 목록뿐이다. `TerminalService.loadNodePty`가 node-pty 1.1 private hook을 spawn 전에 검사/교체하므로 의존성 모양이 바뀌면 안전하지 않은 세션을 만들지 않는다. 전체 child_process나 설치된 node_modules를 패치하지 않는다. `conpty-console-host.test.ts` 6개와 `Report/qa176/conpty-cleanup.spec.ts`의 실제 여섯 번 시작·echo·종료·자식 조회로 확인한다. 반복 soak도 예상치 못한 GUI 재실행을 명시 실패로 검사한다.

`desktop/test/e2e/execution-log.spec.ts`의 `sendOneMessage`는 기존 대화 region이 아니라 새 요청의 텍스트가 있는 region을 확인한다. §17.2는 설정 복원 목적의 clean restart이므로 첫 run을 UI에서 중단하고 해당 run-end를 확인한 뒤 닫는다. 실행 중 패키지 앱은 종료 확인을 하네스가 답하지 못하면 강제 종료돼30초 안전 lease가 남는다. 이를 없애는 제품 수정은 하지 않는다. 별도 `Report/qa176/restart-log.spec.ts`는 강제 종료 후 거절 안내·만료 뒤 수동 재시도·새 run-start의 설정을3회 검증한다. 원래 실패와 보완 후 source9개/packaged17개는 별도로 기록한다.

최종 제품 소스는 712개 hash digest `ca9ed8299dd526a9dac3d145c4815175cd0912c3842f7beeb62d04a64e68915a`로 고정했다. root 4,662/1skip·heavy39·Desktop 비 E2E 4,266·전체 GUI 173/173·후속 source 로그9/9·packaged17/17을 확인했다. 원래 verify:all의 실행기 fail-fast exit1과 Node24.21.0 전체 GUI 재실행 exit0를 구분한다. 실제 Swift/Qwen은 각각 파일 수정·원본 테스트 보존·독립4 assertions·정상 final_answer를 검증했다. 3회 반복은 300cycle/3,363행동이며 첫 두 회는 viewport, 마지막 회는 Win32 실제 창25회 변경이다. source/main·agent·ConPTY helper·preload bytes와 r3 ASAR 동일성, 두 VSIX의6개 핵심 모듈 compiled bytes도 대조했다. 기계 판독 최종 집계와 A~L 보고서는 `Debug/qa176-release-readiness-20261027/`에 있다.
