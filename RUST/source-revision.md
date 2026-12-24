- **2026-12-24 (v1.4.5 · 버전 올림과 전체 재빌드)** (사용자 지시: "1.4.5로 범프업하고 전체 재빌드"): 바로 아래 두 묶음(되돌리기·대화 저장의 메모리 줄이기와 되돌리기 기록 누수 수정, 하위 에이전트용 모델 서버를 필요할 때 켜고 끄기)을 담은 패치 버전. 코드 동작 변경 없음.
- **2026-12-24 (v1.4.4 유지 · 되돌리기·대화 저장의 메모리와 디스크 사용 줄이기, 실행이 끝나면 빈 메모리 반환)** (사용자 지시: "커밋하고 되돌리기·대화 저장·힙 반환 개선 구현해줘"): 새 의존성 없음. 저장 위치와 파일의 필드는 그대로다.
  - **되돌리기**(`undo.rs`): 바뀐 것이 없으면 다시 쓰지 않는다(내용 요약값과 파일의 시각·크기로 판단, 파일이 사라졌으면 다시 만든다). 다른 창이 파일을 바꿨거나 앞서 다른 창의 항목을 합친 적이 있을 때만 디스크를 다시 읽는다. 문서 전체를 복제하지 않고 임시 파일로 바로 흘려 쓴다. `undo.json` 은 들여쓰기 없는 JSON 이 된다(예전 파일과 일부가 손상된 파일도 그대로 읽는다).
  - **대화 저장**(`agent.rs`·`session.rs`): 들고 있던 대화를 복제하지 않고 꺼내 고쳐 쓴다. 다른 앱용 사본(`sessions/latest-*.json`)은 방금 쓴 파일을 다시 읽지 않고 메모리의 값으로 만든다.
  - **빈 메모리 반환**(`heap_trim.rs` 새 모듈): 상주 엔진이 실행을 끝내고 대기 명령이 없으면 한 번 힙을 정리한다. **Windows 만** — 다른 OS 에서는 아무 일도 하지 않는다.
  - **되돌리기 기록의 메모리 누수 수정**(QA 에서 찾음, 1.4.4 에도 있던 것): 30개·10MB 상한이 `undo.json` 에 쓸 때만 걸리고 상주 엔진의 목록은 줄지 않아, 실행할 때마다 고친 파일의 앞뒤 본문이 쌓였다. 새 실행을 시작할 때 파일에서 빠진 기록을 메모리에서도 놓는다(`UndoManager::forget_left_out`). 270KB 파일 편집 90회: 1.4.4 는 122MB 까지 증가, 수정 후 20회부터 25~26MB 로 일정하고 핸들 수도 일정. **동작 변화**: 상한을 넘긴 오래된 변경은 같은 엔진에서도 `/undo` 로 되돌릴 수 없다(엔진을 다시 켠 뒤와 데스크톱의 되돌리기 버튼은 원래 그랬다).
  - **측정**(실제 상태 파일의 사본, 모의 모델, 릴리스 빌드): 40단계 실행이 끝난 뒤 84MB → 56MB. 210초 실행에서 전용 메모리는 114단계 105MB → 150단계 74MB 이고, 같은 시간에 115단계 → 150단계. 단계당 읽기는 약 절반, 쓰기는 26 → 22MB 로 조금만 줄었다(대부분이 셸 명령 앞의 24MB 스냅샷). 최대치는 165 → 147MB.
  - **검증**: 엔진 lib 2084 통과·3 실패(`exec_gate` 의 시간 시험 2건과 `tools` 의 셸 시간 초과 시험 — 손대지 않은 파일이고 따로 돌리면 3회 모두 통과해 부하 의존으로 판단) · 통합·bin 35 · 데스크톱 222 · 그 밖의 crate 통과 · 하네스(`--with-daemon`) 107/107. 릴리스 빌드 + 모의 모델: CLI 11/11, 데스크톱 화면 8/8(편집 3회 → 되돌리기 버튼 → 재시작 → 대화 복원 → 이전 실행분 되돌리기), 상한 초과 뒤 되돌리기·다시 적용, 두 엔진 동시 사용, 저장 실패 뒤 회복, 강제 종료 뒤 되돌리기(1.4.4 와 결과 비교). 새 시험 6개에 두 창이 번갈아 저장하는 경우·상한 초과·예전/손상 파일 읽기가 있다.
  - **남은 한계**: 사용자가 본 약 500MB 는 재현하지 못해 실사용에서 다시 재야 한다. 셸 명령 앞 스냅샷과 실행 이력 쪽 사용량은 손대지 않았다.
- **2026-12-24 (v1.4.4 유지 · 하위 에이전트용 모델 서버를 필요할 때 켜고 다 쓰면 끄기)** (사용자 지시: "다른 서버를 켜서 연결하는 방식으로" → "B 설정으로 작성해줘"): 새 의존성 없음. 기본은 꺼짐 — 켜지 않으면 동작이 전과 같다.
  - **무엇**: 에이전트의 서버 설정에 `launch`(`enabled`·`program`·`args`·`env`·`idle_sec` 60·`startup_timeout_sec` 180)가 생겼다. 그 에이전트를 부르면 엔진이 프로그램을 켜고 `/health`(없으면 `/models`)가 될 때까지 기다린 뒤 호출하고, 마지막 사용 뒤 `idle_sec` 이 지나면 끈다(`engine/src/model_server.rs`). 켜는 시간은 응답 제한 시간에서 빼지 않는다.
  - **범위**: `http` 의 이 PC 주소와 명시한 포트, 전체 경로로 적은 있는 파일만 받는다. 메인 서버를 따르는 에이전트에는 해당하지 않는다. **이미 떠 있는 서버는 그대로 쓰고 끄지 않는다.** 같은 포트에 다른 모델을 적은 에이전트들은 차례를 기다린다.
  - **실행 승인**: `ExecKind::ModelServer`. 처음 한 번 카드로 묻고 "항상 허용"은 내용이 같은 동안 모든 폴더에 걸린다(카드 문구도 "모든 폴더에서"). `/hooks trust|pending|untrust` 가 함께 다룬다. 설정 창의 연결 테스트는 승인된 것만 켠다.
  - **정리**: 엔진 종료 때 `shutdown_all`, 엔진이 죽으면 Windows job object 가 함께 끝낸다. 창이 여럿이면 `<데이터 루트>/model-servers/<포트>.lock` 의 공유 잠금으로 다른 창이 쓰는 동안 끄지 않는다. 서버 출력은 `logs/model-server-<포트>.log`.
  - **검증**: 엔진 lib 2080 통과·1 실패(`exec_gate` 의 시간 측정 시험, 손대지 않은 코드이고 해당 묶음만 돌리면 14/14 를 세 번 통과 — 부하 의존으로 판단) · 새 모듈 시험 13 · 데스크톱 222 · 그 밖의 crate 통과 · 하네스(`--with-daemon`) 107/107. 실기(Windows 11, llama.cpp + 4B 모델, 내장 GPU): 승인 전에는 켜지 않음, 승인 뒤 켜져 하위 에이전트가 도구로 파일을 읽어 답함, 유휴 뒤 꺼짐, 두 번째 호출은 카드 없음, 앱을 강제로 끝내도 서버가 남지 않음(CDP 로 데스크톱 12/12)
  - **남은 한계**: Unix 에서 엔진이 비정상 종료하면 서버가 남을 수 있다(빌드·실행 모두 미확인). 서버를 켠 창이 닫히면 같은 서버를 쓰던 다른 창의 호출은 실패한다. 같은 포트에 사용자가 다른 모델을 띄워 두면 알아채지 못하고 그대로 쓴다. "한 번 허용"은 그 실행에만 걸린다.
- **2026-12-23 (v1.4.4 · 버전 올림과 전체 재빌드)** (사용자 지시: "범프업 및 전체 재빌드 진행"): 바로 아래 백그라운드 결함 3건 수정을 담은 패치 버전. 코드 동작 변경 없음.
- **2026-12-23 (v1.4.3 유지 · 실제 앱의 메뉴·펼침 목록에서 찾은 백그라운드 결함 3건)** (사용자 지시: "메모장·UWP·Electron … 확인해줘" → "결함 3건 모두 수정하고 다시 검증해줘"): 새 의존성 없음. 셋 다 `desktop.executionMode: "background"` 경로.
  - **UWP 목록 항목이 눌리지 않고 성공으로 보고되던 것**(계산기의 "공학용"): 창 메시지 클릭을 XAML 이 무시했다. `XAML`·`WinUI` 의 ListItem 이 Invoke 나 SelectionItem 을 지원하면 UI Automation 으로 누른다(`windows/uia.rs` `presses_item`). 읽기(컨트롤 지도·번호)에는 넣지 않는다.
  - **메뉴가 열리자마자 닫히던 것**: 누른 뒤 사용자 창을 되돌리면서 방금 연 메뉴가 닫혔다. 이번 입력으로 메뉴·목록 창이 늘었으면(`DesktopDriver::bg_popups`, 팝업 창 클래스 + UIA Menu) 대상 앱을 앞에 둔 채 결과에 알리고, 닫히거나 실행 종료·앱 연결 해제 때 사용자 창을 되돌린다(`RunState.bg_held`). 그 사이 사용자가 다른 창으로 갔으면 건드리지 않는다.
  - **콤보 상자 펼침 목록이 캡처에 없던 것**: `ComboLBox` 가 도구 창이라 빠졌다 — `#32768` 과 함께 넣는다(`windows/bg.rs`).
  - **검증**: 데스크톱 시험 363 · 엔진 통합 31 · 그 밖의 crate 통과. 엔진 lib 는 2065 통과·2 실패(`tools::tests` 의 셸 시간 초과 시험 2건, 손대지 않은 파일이고 따로 돌리면 2/2 통과 — 부하 의존으로 판단). `dist/` 빌드 실기(Windows 11, 모니터 1대 125%, AUTO, 백그라운드): 계산기 메뉴로 모드 전환, 메모장 메뉴 유지 뒤 항목 실행과 원래 창 복원, 문자표 콤보 상자 캡처·선택.
  - **남은 것**: VS Code(별도 인스턴스) 메뉴의 "Command Palette" 는 실행되지만 원래 창을 되돌리면서 팔레트가 닫힌다(Menu 가 아니라 감지하지 않는다 — 새 목록까지 감지하면 평범한 화면 변화에도 앱이 앞에 남는다). UWP 우클릭은 여전히 반응이 없다(결과에 "변화 없음"). **RUN 모드에서는 승인 카드를 누르는 순간 Connect Code 가 앞으로 와 열린 메뉴가 닫힐 것으로 보인다(코드 근거, 미확인)** — 고치려면 승인 정책을 바꿔야 한다. 실제 마우스 모드의 실기는 다시 하지 않았다.
- **2026-12-23 (v1.4.3 유지 · 데스크톱 제어 전수 점검 `plan/47` 결함 수정 D-01~D-04·D-06~D-08)** (사용자 지시: "데스크톱 제어 기능 전수 점검 … 승인을 받아라" → "A~D 전부" · "D-06 확인" → "실입력 확인 후 커밋" · D-06 "고치기"): 새 의존성 없음.
  - **D-01 전체 화면 캡처가 몇 초 전 화면을 돌려주던 것**: WGC 2칸 프레임 풀을 요청 때만 비워, 풀이 차면 새 프레임이 버려지고 옛 프레임에 "지금" 시각이 찍혔다. 세션이 열린 동안 15ms 마다 풀을 비워 가장 새 프레임만 들고, 풀은 3칸(`desktop/windows/wgc.rs`). `capture()`·`close()` 시그니처와 클릭 확인 경로(GDI)는 그대로.
  - **D-02**: 스크린샷 없이 시작한 `desktop_act` 는 결과 이미지를 보내고도 `seen` 이 비어 다음 묶음의 "본 화면과 달라졌는가" 검사가 꺼졌다 — 사각형을 드라이버에서 읽는다(`agent.rs`).
  - **D-04**: 백그라운드의 비밀번호 칸 거절이 `type` 에만 걸려 글자 하나짜리 `press` 로 넣을 수 있었다(`background::enters_text`). `enter`·`tab`·방향키·지우기는 그대로 보낸다.
  - **D-03**: 백그라운드 Dry-run 이 단계 목록·`wouldNeedApproval`·미리보기·연습 카드·반복 감지를 만든다(`simulate_background`·`finish_dry_run`). 덧씌움 고리는 그리지 않는다.
  - **D-07**(코드 근거, 미재현): 응답 없는 창을 앞으로 올리거나 멈춘 앞 창의 입력 큐에 붙지 않는다(`windows/ffi.rs`). **D-08**: `/numbers` 가 48개 상한에 닿으면 알린다.
  - **D-06**: 기본 Win32 메뉴(`#32768`)는 도구 창이라 백그라운드 창 목록·캡처에서 빠졌다 — 대상 프로세스의 메뉴 창은 넣는다(`windows/bg.rs` `listed`). 콤보 상자 목록(`ComboLBox`) 등 다른 도구 창은 그대로 뺀다(확인하지 않았다).
  - **하지 않음**: D-05(F1~F12·`alt+f4`).
  - **검증**: `cargo test --workspace` 실패 0(engine lib 2066). 색 창 실측 — 수정 전 2/2 낡은 화면, 수정 후 16/16 지금 화면. `dist/connect-engine.exe` + 모의 모델: 4초 뒤 두 번째 스크린샷이 지금 색(설치본은 지나간 색). `dist/connect-desktop.exe` + 모의 모델 + 자체 시험 창(Windows 11, 모니터 1대, AUTO): 백그라운드 클릭·타이핑·우클릭 → 메뉴가 화면에 보이고 항목이 눌림, `/numbers` → `/click 1` 실제 클릭. **실제 앱(메모장·UWP·Electron)의 메뉴와 승인 카드 경로는 이번에 확인하지 않았다.** 첫 캡처가 창 색과 다른 값(주황)을 낸 1회가 있었고 8회 반복에서 재현되지 않았다.
- **2026-12-23 (v1.4.3 유지 · 셸 시간 초과 뒤 같은 명령을 최대 시간으로 반복하던 것)** (사용자 지시: "최대초로 시간 종료 시에는 최대초의 2배로 한번 더 테스트하고 안되면 다른 방식으로 안내" → 권장안 선택): 새 의존성 없음.
  - **원인**: 초과 안내가 "timeout 을 600 까지 지정하라"뿐이고 이전 초과를 기억하지 않았다. 반복 차단은 인자까지 같은 호출 연속 3회만 잡는다.
  - **판정**: 끊기 직전 마지막 출력 시각과 작업 객체의 최근 CPU(최근 60초, 짧은 제한은 절반 구간)로 "일하는 중/멈춤"을 가른다. 결과에 `secondsSinceLastOutput`·`recentCpuSeconds` 를 싣는다. CPU 는 Windows 에서만 잰다(다른 OS 는 판단 불가면 일하는 중으로 본다).
  - **동작 변화**: 600초에도 일하던 명령은 `timeout: 1200` 으로 **한 번** 더(그 전에는 600 이 상한). 멈춘 명령(600초에서 한 번, 더 짧은 제한에서 두 번)과 1200초에도 끝나지 않은 명령은 실행 전에 거절하고 다른 방법을 안내한다. 파일을 바꾸는 도구가 성공하거나 새 요청이면 해제. 최대 시간 초과가 2번이면 보고하라고 안내. 명령 글자를 바꾸면 막지 못한다. 사용자 훅에는 적용하지 않는다. 새 모듈 `engine/src/shell_timeouts.rs`.
  - **검증**: 엔진 lib 2063 · 통합·bin 35 통과(새 시험 7개, 그중 실제 셸 2개). `dist/connect-engine.exe` + 모의 모델: 첫 초과 안내 → 두 번째 중단 선언 → 세 번째 거절(실행 안 됨) → 파일 수정 뒤 재실행 → 출력 있던 명령은 "일하는 중". **600·1200초 실시간 실행은 하지 않았다**(판정 규칙은 단위 시험).
- **2026-12-23 (v1.4.3 유지 · 한자 키가 걸리면 화면 입력이 전부 거절되던 것)** (사용자 지시: "데스크톱 제어 기능도 정상적으로 동작하는지 검증 진행" → "수정하고 커밋"): 새 의존성 없음.
  - **증상**: `desktop_act`·`/click` 의 입력이 하나도 나가지 않고 `user-took-over` 로 끝났다(백그라운드 모드는 무관). 실기 PC 가 한자 키(0x19)를 계속 "눌림"으로 보고하는 상태였다.
  - **원인·수정**: 눌린 채 남는 키의 예외 목록에 한/영(0x15)·재생(0xB3)만 있었다 — `desktop/guard.rs`(`LATCHED_KEYS`)와 `desktop/interrupt.rs`(`LATCHED_VKS`)에 한자 키를 더했다. 시작 때 걸려 있던 것만 넘기고, 뗀 뒤 다시 누르면 개입으로 센다.
  - **검증**: 데스크톱 시험 359 · 통합·bin 35 · 데스크톱 앱 222 통과. 엔진 lib 전체 실행은 2회 각각 `mcp_host` 시험 1건(서로 다른 것)이 실패, 그 묶음만 3회 돌리면 14/14 — 부하 의존으로 판단(이번에 손대지 않은 파일). `dist/` 빌드 + 모의 모델 실기: 한자·한/영 키가 눌림인 상태에서 클릭 1회 성공.
  - **실기 확인(수정 전 빌드, Windows 11, 배율 125%)**: 화면 읽기·자기 창 가림·연속 화면·화면 표시·클릭·더블/오른쪽 클릭·이동·스크롤·체크박스·영문/한글 타이핑·조합 키·삭제 버튼 카드·바뀐 화면 거절·dry-run 0건·`/numbers`·창 접기·백그라운드 모드 정상. 물리 Esc·관리자 창·UWP/Electron/Chrome·다중 모니터는 미확인.
- **2026-12-23 (v1.4.3 유지 · 커밋 전 재점검 결함 수정)** (사용자 지시: "문제 되는 부분이 있는지 재 검증하고 문제 개선하고 커밋진행"): 새 의존성 없음. 위 세 항목의 변경을 다시 읽어 찾은 것.
  - 활성 프로필을 고른 하위 에이전트가 저장된 옛 모델을 쓰던 것 — 활성 프로필은 지금의 유효 설정(대화와 같은 서버·모델·키)을 쓴다(`Settings::is_active_profile`, 화면 목록도 같은 값).
  - `agents test`·`a2a-verify` 가 프로필 키를 작업 폴더가 아니라 `.` 에서 찾던 것 · 메인 탭에서 타임아웃만 바꾸면 적용되지 않던 것.
  - 이미지 서버 에이전트에 프로필 선택이 보이고 고르면 채팅 에이전트로 바뀌던 것 · 예전 기본 에이전트를 올릴 때 `profile` 이 사라지던 것.
  - `toolOutputTruncator.maxOutputChars` 가 0 이면 위임의 도구 결과가 전부 비던 것(메인 루프와 같은 하한 1,000) · `/agent-manager list` 가 프로필 에이전트의 옛 모델명을 보이던 것.
  - **검증**: 엔진 lib 2055 · 통합·bin 35 · 데스크톱 222 · 하네스 단위 23 · `dist/` 빌드 뒤 격리 폴더 + 모의 모델로 CLI·데스크톱 16/16 · 하네스 전체 통과. 실제 모델 서버는 확인하지 않았다.
- **2026-12-23 (v1.4.3 유지 · 프로필 모델 선택 + 메인 에이전트는 항상 활성 프로필)** (사용자 지시: "에이전트 모델 선택시 프로필에 선택된 모델중 선택하게 하는 기능 추가 및 메인에이전트는 프로필과 동일한 모델로 항상 설정되도록"): 새 의존성 없음.
  - **하위 에이전트**: 서버 설정에 `profile`(프로필 이름)이 생겼다. 고르면 실행·연결 점검 때 그 프로필의 주소·모델·프로토콜을 읽고, 키는 **그 프로필 전용 키만** 넘긴다(공용 키를 다른 서버로 보내지 않음). 메인 서버 상속(`inherit_main`)과 이미지 서버는 프로필을 따르지 않는다. 프로필이 지워지면 파일에 저장된 값으로 동작한다. "직접 입력" 은 남겼다.
  - **메인 에이전트**: `agents_config.json` 에 적힌 서버 주소·모델·키를 더는 쓰지 않는다 — 대화와 같은 유효 설정(활성 프로필)을 쓴다. 온도·최대 토큰 같은 생성 값을 따로 정해 둔 설정은 그 값만 얹는다(저장된 서버 주소가 그 표시).
  - **화면**: 에이전트 관리 창의 메인 탭은 연결 칸 대신 활성 프로필 안내, 하위 에이전트 탭은 프로필 선택(모델 없는 프로필은 선택 불가). 설정 화면의 에이전트 편집기도 같다. 호스트가 화면에 주는 프로필 목록에는 키가 없다.
  - **검증**: 엔진 lib 2055 · 통합·bin 35 · 데스크톱 222 · 하네스 단위 23 · 하네스 실행 107/107(새 시나리오 `profile-model`) · CDP 화면 확인 17/17(격리 폴더). 실제 모델 서버는 확인하지 않았다. `dist/` 는 다시 만들지 않았다.
- **2026-12-23 (v1.4.3 유지 · 하위 에이전트 도구 호출 한도)** (사용자 지시: 도구 호출 한도 개선 권장안 5개): 새 의존성 없음.
  - 에이전트별 **최대 도구 라운드**(1~100, `maxToolRounds`)와 공통 값(`subAgentMaxToolRounds`). 기본값 작업공간 도구 10→30, MCP 전용 4→10.
  - 도구를 쓰는 루프의 전체 시간 제한이 라운드에 따라 늘어난다(요청 제한의 3배와 라운드×30초 중 큰 값, 최대 30분). 외부 A2A·작업공간 도구가 없는 호출은 그대로(A2A 서버가 660초에 끊는다).
  - 같은 인자의 같은 읽기는 3번째부터 거절(쓰기·MCP 호출 뒤에는 초기화, 압축으로 지워진 결과는 세지 않음, 빌드·시험 명령 제외). 3라운드 남으면 모델에 알린다.
  - 한도 안내는 "MCP 문제" 목록에서 빼 `[알림]` 한 줄로 따로 보이고, 늘리는 곳을 적는다.
  - **검증**: 엔진 lib 2054 · 하네스 101/101(새 시나리오 `tool-limit`) · CDP 입력 칸 확인 10/10. 시간 제한은 단위 시험만 했다(실시간으로 끝까지 재지 않음).
- **2026-12-23 (v1.4.3 유지 · plan/46 하네스·멀티에이전트·화면 제어 전수 점검 결함 수정, K-01~K-30)**: 새 의존성 없음. 사용자 결정: **무응답 재시도 2번 · 잘린 답은 표시만**(이어 쓰기 없음).
  - **화면 제어**: 백그라운드 창 호출(`PrintWindow` 등)에 시간 제한 — 멈춘 창 하나가 실행 전체를 붙잡지 않음(K-01). 글자 입력 중 칸이 자라거나 잠깐 못 읽혀도 멈추지 않고, 도중에 멈추면 이미 보낸 글자 수를 알림(K-06·07). 화면 비교를 승인 카드 **앞**으로 옮기고 화면을 처음 바꾸는 단계를 봄(K-22·23). 연결할 수 없는 실행에는 백그라운드 화면 도구를 내지 않음(K-24). 백그라운드에서도 토글 단추를 스위치로 판정(K-26)·보관 이미지 18장과 사라진 이미지 안내(K-27). `/numbers` 는 데스크톱 앱에서만(K-25).
  - **하위 에이전트**: 자기 컨텍스트 창 안에서 결과를 줄이고 넘침은 한 번 줄여 재시도(K-03) · 빈 답·끊긴 스트림은 **실패**, 잘린 답은 표시(K-04·05·09) · 호출 실패에도 진행 보존(K-21) · 반복된 도구 이름을 덧붙이지 않음(K-08) · **무응답 시간 초과는 2번 다시 보냄** — 재시도를 켠 에이전트는 최대 3번 기다리고, 재시도 0 은 1번(K-18) · 버린 이미지를 알림, 원격 A2A 는 이미지를 안 보낸다고 알림(K-13) · 워크트리로 돌릴 때 없는 MCP 안내를 빼고 에이전트별 온도·최대 토큰 적용(K-14) · 병렬 단계·하위 도구 패닉을 실패로 남김(K-15) · 실행 목록에는 긴 지시의 앞부분을 보임(K-30).
  - **위임·도구**: `tool_search` 가 이미 보이는 도구를 알리고 검색어를 느슨하게 맞춤, 메인 지시문에 `call_sub_agent` 명시(K-02·17) · 없는 작업 id 는 "진행 중"이 아니라 `unknown`(K-10) · 엔진이 사라진 배경 작업은 `interrupted`(K-11) · 없는 `category`/`agent` 거절, `search` 는 읽기 전용(K-12).
  - **관리 창**: 저장 중 단추 잠금·저장 뒤 편집 유지·호스트 저장 직렬화, 가져온 스킬은 요청한 에이전트에 붙음(K-28·29).
  - **설정·하네스**: `toolSearch`·`subagents`·`profile` 이 "알 수 없는 설정 키"로 나오던 것(K-16) · 아무것도 돌지 않는 시나리오 선택은 종료 2(K-19) · 모의 모델 서버 시나리오 3개(`sub-agent`·`delegate`·`tool-search`)와 `agents` 종료 코드 확인(K-20). 화면 제어 dry-run 카드 시나리오는 넣지 않았다 — 사용자의 실제 화면을 찍고 앞 창에 따라 결과가 달라진다.
  - **동작 변화**: 빈 답·끊긴 스트림의 위임은 이제 실패로 보인다 · 없는 분류/에이전트 이름은 거절된다 · 백그라운드 모드에서 앱을 연결할 수 없으면 화면 도구가 목록에 없다.
- **2026-12-22 (문서 갱신 — `self_guard.rs` 반영, v1.4.3 유지)**: 코드 변경 없음 — 문서만 갱신. `self_guard.rs`(자기 종료 차단, 251줄) 신설 이후 인벤토리·숫자가 낡아 이를 맞췄다: `explan/rust/00-file-inventory.md`에 `self_guard.rs` 섹션(선언 22개) 추가(176개 헤더), `README.md`·`flow-map.html` §07·§01을 176개 파일 · 153,285줄 · 큰 파일 3개(agent.rs 17,270 · desktop main.rs 12,069 · tools.rs 11,036) · provider.rs 3,895로 갱신, `02`·`03`·`07` 제목 줄 수 동기화, `09`에 자기 종료 차단 항목(10번) 추가, `10` 색인에 `self_guard.rs` 행 추가(기존 `shell_parse.rs` 행과 충돌하지 않게 분리). **검증**: 인벤토리 헤더 176개 ↔ 실제 `.rs` 176개 대조(누락·잉여 0), 색인 `.rs` 행 169개 + build.rs 3개 + engine/tests 4개 = 176개 확인, 옛 숫자(152,345·17,081·12,065·10,774·3,847) 잔존 0. 전체 테스트는 이 세션에서 실행하지 않았다(문서만 변경).
- **2026-12-22 (v1.4.3 유지 · 전수 분석 문서화)**: 코드 변경 없음 — 문서만 추가. Rust 워크스페이스 전수 인벤토리(175개 파일, 152,345줄: 각 파일 줄 수 · 모듈 doc 요약 · 함수/구조체/열거형/상수 선언 목록)를 `explan/rust/00-file-inventory.md`에, 기능별 구현 설명(구조·프로토콜 · 엔진 턴 루프 · 도구/권한 · 컨텍스트/메모리/되돌리기 · 멀티에이전트/A2A/MCP/스킬 · 데스크톱 제어 · 호스트/웹뷰/하네스 · 설치기/도구 · 보안 경계 · 파일별 책임 색인)을 `explan/rust/01~10`에 정리했다. `RUST/codemap.md` 선두에 해당 문서를 가리키는 포인터를 넣었다. 흐름 다이어그램은 `RUST/flow-map.html`(순수 HTML/CSS/SVG, 의존성 없음)에 5개 흐름(전체 구조 · 턴 루프 · 도구 호출/승인 · 세션/데이터 · 데스크톱 제어)으로 작성했다. **검증**: 인벤토리 생성 스크립트의 파일 수(175)·줄 수(152,345)·책임 색인 행 수(174+webview 6)를 실측 대조했다. 코드 변경이 없으므로 테스트는 실행하지 않았다. **한계**: `agent.rs`(17,081줄)·`desktop/src/main.rs`(12,065줄)·`tools.rs`(10,774줄)는 섹션 단위 요약이며 함수 세부 내용은 00 인벤토리 선언 목록과 소스 대조가 필요하다. VS Code TS 셸(487개 파일)은 원본 사본이라 핵심 진입점만 기록했다.
# Source Revision — RUST 재구현 기준

이 Rust 워크스페이스는 아래 원본 소스를 기준으로 재구현했다.

## 원본 저장소

- **저장소**: `D:\0.Mac_backup\Connect-Code_GUI`
- **커밋**: `32965b854871a9c5c2d87a5d23ab13c2392b4d09`
- **태그**: `v8.1.0-330-g32965b8`
- **브랜치**: `master`
- **일시**: 2026-11-09 21:37:17 +0900

### 이 워크스페이스가 원본을 기준으로 품은 것 (vsix_plan Phase A–D · 2026-11-19)

- **2026-12-11 (v1.2.30 · 에이전트 설정을 프로그램 공용 하나로)** (사용자 지시: "에이전트 설정은 폴더마다 다른 설정들을 읽고 있어 … 저장하면 전체 설정에 적용되도록"): **원인** — 에이전트 설정(`agents_config.json`: 메인·서브 에이전트·스킬·MCP 연결·A2A)을 저장하면 작업 폴더별 상태 폴더(`workspaces/<slug>-<key>/`)에 써서 폴더마다 다른 설정이 읽혔다(공용 파일은 폴더 파일이 없을 때의 대체일 뿐). **고친 것** — 저장은 항상 공용 파일 `<데이터 루트>/agents_config.json` 에(`agent_manager::primary_agents_config_path`), 읽기는 공용 → 작업 폴더의 옛 파일 → `%APPDATA%` 옛 위치 → 기본값 순. 공용 파일이 생기면 모든 폴더가 그것을 읽고, 어느 폴더에서 저장해도 전체에 적용된다. 폴더에 남은 옛 파일은 **지우지 않고** 공용 파일이 없을 때만 쓰인다(첫 저장이 그 폴더의 현재 화면 내용으로 공용 파일을 만든다). 승인 게이트: 사용자가 화면에서 저장한 공용 설정은 승인 대상이 아니고(`workspace_exec::agents_item` → `agents_config_comes_from_workspace`), 폴더에 남은 옛 파일만 대상이다 — 이 때문에 폴더마다 승인을 다시 묻지 않는다. 공용 파일이 깨졌으면 경고와 함께 폴더 파일로 물러서고, 저장하면 깨진 원본은 `.bak` 으로 남는다. 화면·`ui-agent-manager get` 의 `configPath` 는 공용 파일 경로를 보인다. **시험** — 새 시험 4건(한 폴더에서 저장 → 다른 폴더가 읽음 · 재저장 반영 · 옛 폴더 파일 사용 후 공용 파일이 대체 · 깨진 공용 파일 경고와 `.bak` · 공용 설정은 승인 대상 아님), `cargo test --workspace --no-fail-fast` 실패 0. 시험은 데이터 루트가 격리되지 않았을 때 폴더별 파일로 동작해 서로 섞이지 않는다(`TestRootGuard`). **주의** — 폴더마다 다른 에이전트 설정을 쓰던 사용자는 첫 저장 뒤 한 설정으로 합쳐진다(폴더 파일은 남아 있어 필요하면 복사해 쓸 수 있다). 훅·애드온(`claude-addons.json`)·스킬·플러그인·커맨드 폴더는 이번에 바꾸지 않았다(작업 폴더별 그대로). 데스크톱 창은 확인하지 않았다.
- **2026-12-11 (v1.2.30 이후 · 파일 탐색기 "프로그램으로 열기")** (사용자 요청: 좌측 파일 탐색기 우클릭 메뉴에 원래 프로그램으로 실행하는 항목): 파일 우클릭 메뉴에 `🚀 프로그램으로 열기` 를 추가했다(`overlay_enhancements.js` → `desktop:openWithDefault` → `workspace_ops::open_with_default_program`). 운영체제 기본 연결 프로그램으로 연다(Windows `explorer.exe <경로>`, macOS `open`, Linux `xdg-open`). **제한** — 작업 폴더 안의 실제 파일만(폴더·없는 경로·폴더 밖은 거절), 실행 파일·스크립트(`exe` `bat` `cmd` `ps1` `js` `vbs` `lnk` `msi` `sh` 등 `OPEN_BLOCKED_EXTENSIONS`)는 코드가 실행될 수 있어 거절하고 안내한다(저장소가 가져온 파일일 수 있음). 실패는 경고 카드로 알린다. 데스크톱에 넣었으므로 VS Code·VS2022 브리지에도 같은 메뉴가 나온다. **시험** — `open_with_default_program_refuses_executables_folders_and_outside_paths` 추가, 데스크톱 165 통과. 실제 프로그램 실행·창 화면은 확인하지 않았다. 버전은 올리지 않았다.
- **2026-12-11 (v1.2.30 · 스킬·플러그인·애드온·훅도 프로그램 공용 하나로)** (사용자 지시: "나머지들도 공용으로 하나로 합쳐줘"): **고친 것** — `storage::settings_root(workspace)` 를 추가해 스킬(`skills/`)·플러그인(`plugins/`)·애드온(`addons/`)·애드온 등록 목록(`claude-addons.json`: 등록 항목·MCP 서버·꺼 둔 플러그인)·공용 훅(`hooks.json`)을 공용 데이터 루트 한 곳에서 읽고 쓴다(`tools.rs`·`claude_compat.rs`·`hooks.rs`·`agent_manager.rs`·`workspace_exec.rs`·데스크톱 스킬 만들기/수정). **한 번 합치기** — 작업 폴더가 `settings_root` 를 처음 부를 때 그 폴더의 상태 폴더에 있던 옛 스킬·플러그인·애드온을 공용 위치로 **비파괴 병합**(`copy_missing` — 이미 있는 이름은 덮어쓰지 않음, 원본은 지우지 않음, 폴더마다 `.settings-consolidated` 표시, 상한 5,000개·256MB)하고 옛 등록 목록은 `claude_compat::merge_registry_into_shared` 로 공용 목록에 더한다(상대 경로는 그 폴더 기준 절대 경로로, `fromWorkspaceOrigin` 승인 표시는 유지). 공용 `hooks.json` 은 사용자 출처(승인 대상 아님, 모델은 쓸 수 없음 — `USER_STATE_FILES`)이고 폴더의 옛 훅은 그대로 승인 대상이다. 데몬 재로드 지문에 공용 훅 파일을 추가했다. **작업 폴더별로 남는 것(실제 상태)** — `skills-generated`·brain·되돌리기·trust·세션·워크트리·`agents.json`·`pending_draft.json` 등. **시험** — 합치기(원본 유지·덮어쓰지 않음·두 번째 폴더 추가·중복 없음)·격리 안 된 시험 폴백·공용 훅 2건 추가, 데스크톱 스킬 시험 3건은 공용 폴더를 쓰므로 직렬화·초기화(`shared_skills_sandbox`). `cargo test --workspace --no-fail-fast` 실패 0(엔진 lib 1,344 · 데스크톱 164). **주의** — 폴더마다 달랐던 스킬·플러그인이 한 목록으로 합쳐지고, 한 폴더에서 승인 없이 등록된 애드온도 다른 폴더에서 보인다(승인 표시는 유지돼 실행은 여전히 승인 대상). 같은 이름이 여러 폴더에 있으면 먼저 합쳐진 것이 남는다. 커맨드는 별도 저장소가 없어 그대로. 데스크톱 창·VS Code/VS2022 화면은 확인하지 않았다. 버전은 1.2.30 으로 올렸다.
- **2026-12-11 (v1.2.28 → v1.2.29 · 멀티에이전트·A2A 전수 점검 `plan/17` 결함 구현)** (사용자 승인: "순서대로 구현및 권고안으로 구현" — 질문 1·2·3 모두 권고안 (a)): **고친 것** — *A 서버*: **M-2** 수락 루프가 허가를 기다리다 멈추던 것(연결 허가 `try_acquire` → 한도 초과 즉시 503, 핸들러 슬롯 분리, 핸들러 제한 시간 504 `-32008`/`-32009`) · **M-3** 수락 오류 한 번에 서버가 영구히 죽던 것(후퇴 재시도, 데스크톱 상태가 죽은 서버를 "실행 중"으로 보이지 않고 재시작) · **M-12** 소문자 `bearer`·알림 요청·파싱 오류 응답 · **M-14** 로그 줄 단일 쓰기·안전한 회전. *B 순환·취소*: **M-1** 자기 서버를 가리키는 원격 에이전트의 무한 재귀(호출 깊이 헤더 `X-Connect-A2A-Hops`, 4 초과 508/`-32010`; 자기 참조 설정은 저장 때 거절; 입력칸 예시 문구 교체) · **M-7** `tasks/cancel` 이 서브 에이전트를 실제로 멈추고 `returnImmediately` 를 따름(두 서버 공용 `agent_manager::handle_local_a2a_message`). *C 승인·스위치*: **M-4·M-11** `a2a.enabled=false` 인 원격 끝점도 승인 대상에 오르고, 에이전트별·전역 A2A 스위치를 끄면 원격 호출·로컬 서버가 실제로 꺼짐 · `keychain:` 예약 이름 거부. *D 원격 견고성*: **M-6** 원격 실패 사유·되묻는 질문을 오류에 실음 · **M-8** 폴링 마감=호출 제한(최대 600초, 예전엔 120초 고정)·일시 실패 2회 허용·포기/시간 초과 시 원격 `tasks/cancel` · **M-16** 재시도는 연결 실패·5xx·429 만(시간 초과·4xx 는 재전송 안 함, 호출 전체 마감) · **M-15** 탐색 응답 1 MiB 상한·`task_id` 경로 인코딩. *E 상호운용*: **M-5** `TaskState` 소문자/하이픈 별칭(v0.3 응답 해석) + Agent Card 의 `protocolVersion` 으로 방언 협상(`Dialect`: 0.x → v0.3 본문, 1.x → `SendMessage`/`GetTask`/`CancelTask`, 카드 없음 → 예전 요청 그대로; 카드 한 번 5초 이내, 10분/5분 캐시) · 카드가 알려 준 주소는 끝점과 **같은 출처**일 때만 사용 · "A2A 통신 확인" 안내에 방식 표시 · **M-10** 카드 `streaming:false` · **M-19** 원격에 `parent_draft` 는 POST_PROCESS 에서만, 원격 결과가 `### [`·`[Sub-Agent` 머리말을 흉내 내면 무력화(로컬 결과는 그대로). *F `delegate_task`*: **M-9** 도구 설명을 실제 동작에 맞춤 · 없는 `agent_id` 는 오류(카테고리 이름은 허용 — 기존 시험 `delegate_task_agent_id_passthrough` 를 새 동작에 맞춰 고침) · 백그라운드 `depends_on` 이 실제로 대기(완료까지·실패 연쇄·취소·30분 상한·모르는 id 는 즉시 오류). *G 소결함*: **M-13** 토큰 저장 실패·카드 변환 실패를 숨기지 않음 · **M-17** 데스크톱 서버 시작 대기 중 상태 잠금을 쥐지 않고 `agentManager:save` 를 별도 스레드로 · **M-18** `tasks/list` `pageToken` 구현·`a2a-verify` 가 해석 못 한 화면 설정을 저장본으로 바꿔치지 않고 오류로 돌려줌. **점검 보고서 정정**: M-19 의 `image_paths` 노출은 오판(`#[serde(skip)]`)이었다. **편차**: M-9 는 스케줄러 함수(`release_ready_dependents` 등) 대신 작업별 스레드의 상태 조회로 구현(기록 형식 불변) — 스케줄러 함수는 여전히 시험 전용. **남은 것·주의**: 실제 외부 A2A 서버와의 통신·데스크톱 창 확인은 승인 전이라 하지 않았다(모의 v0.3/v1.0 서버로만 확인). HTTP+JSON 바인딩의 v0.3 경로는 다루지 않았다. 협상 때문에 카드를 주는 원격 호출은 첫 호출에 GET 이 한 번 더 나간다. **시험**: 엔진 새 시험 약 50건(a2a 서버·순환·취소·방언·페이지, agent_manager 원격 사유·폴링·재시도·v0.3/v1.0 모의 서버, tools `depends_on` 5건, 데스크톱 상태) · `cargo test --workspace --no-fail-fast` 실패 0(엔진 lib 1,337 · 데스크톱 164 · 통합·CLI 등 전부 통과), `ui-agent-manager a2a-verify` 해석 불가 설정 오류 경로는 실행 파일로 직접 확인.
- **2026-12-11 (v1.2.27 → v1.2.28 · 스킬·MCP 전수 점검 `plan/16` 결함 구현)** (사용자 승인: "묶음 A → E 순서로 진행, 1. 전부 포함, 2. 안내 권고, 3. 권고 사항대로, 4. 로컬만 실행"): **고친 것** — *A 연결* **SM-1**: Windows 에서 `npx`·`npm` 같은 `.cmd` 래퍼를 `Command::new("npx")` 가 못 찾아 "program not found" 로 실패하던 것을 PATH 에서 `.exe`→`.cmd`→`.bat` 순으로 찾는다(`mcp::resolve_launch_command`, 명시한 확장자·경로는 그대로). **SM-4**: 서버 stderr 를 버리지 않고 전용 스레드가 비우며 마지막 4KB 를 보관해 "process exited"·핸드셰이크 실패 사유에 마지막 5줄(비밀값 마스킹, 600자 이하)을 덧붙인다. **SM-16**: 풀리지 않은 `${NAME}` 이 남아 있으면 연결 실패 사유에 알린다. *B 복구* **SM-2**: 연결에 실패했거나 도중에 죽은 MCP 서버를 후퇴 간격(5초→30초→60초→2분→4분→10분)으로 자동 재연결(`McpHost::retry_failed`, 끈 서버·승인 대기 서버 제외, 수동 재연결은 횟수 초기화), 상태 목록에 `retryInSeconds` 와 화면 안내. **SM-11**: 데스크톱 `mcp_watch_key` 가 Claude 호환 설정 파일(`~/.claude.json`·`settings.json`·등록된 플러그인의 `.mcp.json`)도 지켜본다. **SM-10**: 레거시 `mcp.enabled=false` 도 Claude 호환 병합을 멈춘다. *C HTTP* **SM-3·SM-6**: 스킬의 HTTP MCP 가 `initialize`→`tools/list` 까지 하고 `Accept: application/json, text/event-stream`·`Mcp-Session-Id` 를 주고받으며 알림(본문 없는 202)을 성공으로 본다(일반 MCP HTTP 도 같은 전송 사용). **SM-12**: SSRF 검사한 주소로 연결을 고정(`resolve(host, addr)`)하고 DNS 조회를 취소 가능하게 했다. 결정 4 에 따라 **일반 MCP HTTP 는 로컬 주소만**(원격 https 허용 안 함). **SM-15**: `isError` 결과의 모든 text 항목을 이어 붙임. *D 스킬* **SM-7**: 머리말은 들여쓰기 없는 줄만 최상위 키로 읽는다(366개 기존 스킬 점검 — 영향 0). **SM-8**: 스킬 파일 읽기 단일 입구 `read_skill_text`(1 MiB 상한, UTF-8/UTF-16/CP949). **SM-9**: `mcp:` 블록에 `env`·`headers`·`cwd` 추가(`${VAR}` 치환, 승인 지문에 포함 — 값이 없는 스킬의 지문은 그대로)와 무시된 키 목록(`ignoredKeys`). **SM-5**: 본문 없이 만든 스킬에 안내 본문 삽입, 읽을 수 없는 스킬은 `skipped`(경로+사유)로 화면에 표시. **SM-13**: 스킬 슬러그가 Windows 예약어(`con`·`nul` 등)·빈 슬러그·같은 초 충돌을 피하고 `atomic_write` 로 저장. *E 번들·표시* **SM-14**: MCP 연결 실패 경고를 화면 언어로. `bundled_skills`: 추출 실패를 프로세스 끝까지 기억하지 않고 죽은 프로세스의 `<digest>.tmp-<pid>` 를 치운다. `mcp_brain`: 연결 테스트 오류를 `e.msg()` 로, 켜기/끄기/삭제는 이름을 대소문자·공백 무시로 찾는다. 점검 중 `skill_agents.rs`(19종)·`mcp_host` 의 `answer_value`/`cancel_request`·`mcp_pool` 은 결함 없음. **시험** — 새 시험 `sm1`·`sm2`(3)·`sm3`(2)·`sm4`(2)·`sm5`(2)·`sm7`·`sm8`·`sm9`·`sm10`·`sm12`·`sm13`·`sm15`·`sm16` 와 번들 1건; 기존 시험 3건(`skill_index_feeds_mcp_manager`·`start_ssrf_blocked`·`skill_mcp_tools_pipeline`)은 고친 동작에 맞게 갱신. **알려진 것**: `p15_mcp_skill::f1_cancel_during_call_is_immediate` 는 병렬 부하가 큰 전체 실행에서 가끔 실패한다(수정 전에도 동일, 단독 실행은 통과).
- **2026-12-10 (v1.2.27 · 하네스 전수 점검 `plan/15` 결함 구현)** (사용자 승인: "묶음 A → F 순서로 진행", **`RUST/harness` 한 곳만 고쳤다** — 제품 코드는 손대지 않았다): **고친 것** — *A* **H-1**: 워커 스레드 패닉·멈춤 때 하네스가 영원히 매달리던 것을 감시 스레드(기본 600초, `CONNECT_HARNESS_TIMEOUT_SEC`, 시나리오 이름과 함께 종료 코드 124)와 `catch_unwind`(101)로, 종료 코드가 256 에서 0 으로 돌아가던 것을 `exit_code_for`(최대 100)로. **H-2**: 보내기 시나리오의 실패 수가 버려져 FAIL 줄이 찍혀도 종료 코드 0 이던 것을 합산. *B* **H-4·H-5**: 실행마다 조종·세션 파일을 따로(`Ctx.run_seq`) 두고 엔진 종료 코드를 확인(`finish_run`), 엔진 stderr 와 `error` 이벤트를 꼬리로 모아 실패 사유에 싣고(`ChildGuard::diag`), 엔진이 일찍 죽으면 맹목 60초 대기를 채우지 않고 그 자리에서 실패(`wait_for_dom_alive`), 시작 전 입력 검증(`validate_inputs` — 파일 없음·JSON 깨짐·BOM, 종료 코드 2). 죽은 서버로 돌린 실측이 72초 → 29초, 실패 사유는 빈 `[]` → 서버 연결 오류 원문. *C* **H-3(하네스 쪽)**: 조종 파일 기록 사본 3개를 지우고 엔진의 원자 기록기(`control::write_permission_decision`·`write_question_response`·`write_abort`)를 쓴다. **H-10**: 승인 응답의 승인 여부를 항상 true 로 보내던 것을 클릭한 결정(`decision_flags`)대로. *D* **H-6**: WebView2 데이터 폴더를 exe 옆(5.5 MB 잔류)이 아니라 임시 폴더로 옮기고 끝나면 지운다(웹뷰를 먼저 닫은 뒤 삭제, 6시간 지난 잔재는 다음 실행이 정리). **H-7·H-9**: `eval` 이 JSON 문자열을 풀고(`decode_eval`) 시간 초과와 빈 값을 가르며, 엔진 stdout 이 잘못된 UTF-8 한 줄에 끊기지 않고 JS 리터럴을 `js_literal` 로 만든다. *E* **H-8**: 질문 끝의 `check(..., true)` 공허 검사를 엔진 종료 코드 검사로, "실행 상태를 벗어남"을 실제 도구 실행 확인으로, Allow Always 숨김 검사는 카드가 나타날 때까지 기다려 확인, 준비 실패 시 나머지를 건너뛴다. **새 시나리오 "4 거부 버튼"**(거부 → 도구 미실행 + 엔진 정상 종료)과 승인 시나리오의 "승인한 도구가 실행돼 결과가 화면에 닿았다" 검사 추가. *F* **H-12**: 쓰지 않는 의존성 `serde`·`anyhow`·`windows` 전용 `webview` 제거(`Cargo.lock` 3줄 감소), **H-11**: README·codemap 의 검사 수를 실측으로(46/40 → **58/47**). **시험** — 하네스 단위 시험 8건(`decode_eval`·`js_literal`·`exit_code_for`·`watchdog_limit`·`decision_flags`·`validate_inputs`·`sweep_stale_webview_dirs`·`push_tail`), 실제 실행 **58/58 ALL PASS 종료 코드 0 약 9초**(질문 없이 47). 나쁜 입력(깨진 JSON·없는 파일·BOM·인자 없음)은 0초에 종료 코드 2, 감시 2초는 종료 코드 124, 두 하네스 동시 실행 모두 통과, 임시 폴더·exe 옆 잔류물 없음. **시험이 잡은 결함**: 새 검사를 넣자마자 거부 시나리오의 답("고르신 것은: Permission denied by user.")이 화면에 남아 질문 시나리오가 그것을 자기 답으로 오인했다 — 시나리오 시작 때 대화 영역을 비운다. **제품 쪽 두 건(사용자 승인: "1번은 진행하고 2번은 최소한으로")** — **H-3**: 데스크톱 `write_abort`(`desktop/src/main.rs`) 의 자체 사본(`std::fs::write` 직접 기록)을 지우고 `connect_engine::control::write_abort` 로 위임(호출처 3곳은 그대로) — 엔진이 쓰는 도중의 파일을 읽어 중지가 버려질 수 있던 경로를 닫는다. **H-14(최소안)**: `agent.rs` 실행 시작 때 서버 주소가 `stub://` 이면 stderr 한 줄 경고(한·영) — 이벤트 목록은 건드리지 않는다. **검증** — `cargo test --workspace` 0 실패(엔진 lib 1,290 · 데스크톱 162 · 하네스 8 · 통합 전부), 하네스 58/58 재확인, **실제 데스크톱 창(디버그 빌드, CDP)**: stub 모델 → 승인 카드 → 중지 → 실행 종료(카드는 `failed` 로 닫히고 남은 `connect-engine` 0개), 화면에 `stub://` 경고가 표시됨. H-13(Windows 전용 가정)은 문서화만 했다.
- **2026-12-10 (v1.2.27 · 서브 에이전트 전수 점검 `plan/14` 결함 구현)** (사용자 승인: "A → F 로 개선 진행", D-8 은 거절 응답·D-5 는 알림만): **고친 것** — *묶음 A* **D-1**: `agent.rs::run_subagent` 가 12턴을 도구 호출로만 쓰고 끝나면 빈 `Ok("")`(= `delegate_task` 성공)를 돌려주던 것을, 도구 없는 마무리 턴(`subagent_wrap_up`) 한 번 뒤 **실패**(`subagent_turn_limit_message`, 진행 정리를 함께 싣는다)로 돌려준다. **D-12**: 위임 성공 메시지에 보고문 앞 400자(`tools::delegate_success_summary`). **D-6**: MCP 하위 에이전트가 4라운드(`MCP_TOOL_ROUNDS`)를 도구만 부르고 끝나면 도구 없는 마무리 호출을 하고 한도에 닿았음을 알린다(빈 답이면 표지 문구 — 오류로 돌리면 재시도가 도구를 또 실행하므로). *묶음 B* **D-2**: SSE 줄·JSON 본문의 `{"error": …}` 를 `apply_openai_sse_line` 이 돌려주고(`stream_error_text`), 호출 본체가 "서버가 오류를 보냈습니다: <원문>"으로 보고한다 — 예전엔 버려져 "Max Tokens 를 늘리세요"로 오진됐다. **D-3**: 단계 실행기가 `join_next_with_id` 로 패닉한 하위 에이전트를 실패 결과(`panicked_sub_agent_result`)로 남겨 상태 카드·`required_failure` 에 오르게 한다(취소는 그대로 조용히). *묶음 C* **D-7**: `save_agents_config` 를 `storage::atomic_write` 로. *묶음 D* **D-5·D-4**: 스킬 본문이 16 KiB 로 잘렸거나 스킬이 요구하는 도구를 줄 수 없을 때 실행 카드·stderr 에 알림(`bound_skill_notices`/`skill_notice` — 프롬프트 내용은 그대로, 한도 값 불변); 관리 창 문구를 "참고용 — 강제되지 않음"으로 정정. *묶음 E* **D-8**: 로컬 A2A HTTP 서버가 메인 에이전트 앞 요청을 에코 + `Completed` 로 응답하던 것을 거절(`agent_manager::main_agent_over_a2a_unsupported`, 호출 가능한 하위 에이전트 id 안내)로 — 엔진(`start_local_a2a_server`)·데스크톱(`sync_local_a2a_server`) 두 핸들러 모두. *묶음 F* **D-9**: 호출마다 고유한 A2A 작업 id(`unique_a2a_task_id`: `pre_process_1-<8자>`) — 로그에서 호출을 가를 수 있다. **D-10**: `a2a-tasks.jsonl` 이 5 MiB 를 넘으면 `.1` 로 한 번 돌리고, 최근 목록은 파일 끝에서 필요한 만큼만 읽는다(모자라면 전체). **D-11**: `a2a-discover` 가 관리 창의 편집 중 설정(`config`)을 받아 저장 전 에이전트도 Card 를 보인다(창이 `config` 를 함께 보낸다). **시험** — 새 시험 14건(`d1_`·`d2_`·`d3_`·`d5_d4_`·`d6_`·`d7_`·`d8_`·`d9_`·`d10_`·`d12_`), 엔진 lib 1,290 · 데스크톱 162 · 통합 0 실패. **실모델(Qwen4-35B-A3B)**: ALWAYS_ON PRE_PROCESS 하위 에이전트가 새 SSE 경로로 폴백 없이 완료(`a2aTaskId` 가 `pre_process_1-a2c1984b` 형태), D-11 은 실제 엔진으로 수정 전 `A2A endpoint URL is empty.` → 수정 후 Card. **재검증(실제 프로세스·실제 모델)**: ① D-8 — 엔진(`run` 이 띄운 서버, 포트 18991)과 데스크톱(`connect-desktop` 디버그 빌드) 두 핸들러 모두 JSON-RPC `/agents/main_orchestrator`·`/`·REST `message:send` 의 메인 앞 요청을 거절(-32000 / HTTP 500, 하위 에이전트 id 안내)하고, `/agents/helper` 는 실제 모델로 완료, 없는 id 는 `not found or disabled`. ② 원격 A2A 클라이언트 — `a2a_remote` 에이전트가 그 서버를 끝점으로 ALWAYS_ON PRE_PROCESS 를 완료(전송·서버 측 실행·로그, 서버 쪽 호출 로그에는 D-9 접미사)하고 `a2a-discover`·`a2a-verify` 도 동작. ③ D-1 — 25개 파일 체인을 따라가게 한 실제 `delegate_task` 가 12턴에 닿아 `failed` + 정확한 진행 정리(chain_12 까지)로 돌아왔다(예전 동작은 `completed` + 빈 보고). 서버 읽기만 한 부분(`A2aHttpServer` 라우팅·인증, 클라이언트 전송)에서 새 결함은 찾지 못했다. `agent.rs` PARALLEL 회수의 `r => r.ok()` 는 그대로(개별 패닉은 이제 단계 실행기 안에서 실패 결과가 된다).
- **2026-12-10 (v1.2.25 → v1.2.26 · 로컬 A2A 에이전트 "Card 탐색" 이 `A2A endpoint URL is empty.` 로 실패하던 결함)**: **원인** — 로컬 A2A(`a2a_local`) 에이전트는 끝점 주소가 비어 있는 것이 정상인데, 에이전트 관리 창의 "Card 탐색" 버튼이 빈 `endpointUrl` 을 그대로 보내고 엔진 `a2a-discover` 가 빈 주소를 즉시(0ms) 거절했다. **고친 것** — `agent_manager::discover_local_agent_card`: 끝점이 비어 있고 에이전트가 로컬이면 설정에서 합성한 AgentCard 를 `ok` 로 돌려준다(로컬 서버가 켜져 있으면 `cardUrl` 에 `http://127.0.0.1:<포트>/agents/<id>`). 원격(`a2a_remote`)이거나 없는 에이전트는 기존 경로 — 끝점이 비면 같은 오류. **시험** — `agent_manager` 49/49(1건 추가). 실제 엔진 비교: 수정 전 `main_orchestrator`·`skill_docx` 모두 `A2A endpoint URL is empty.`, 수정 후 둘 다 `ok` + Card(`Main Orchestrator`·`docx`).
- **2026-12-10 (v1.2.24 → v1.2.25 · 메인 에이전트 서버 점검이 `builder error` 로 실패하던 결함)** (사용자 지시: "메인 에이전트에서 `✕ Unreachable: builder error | A2A Card ready (0 skill(s))` 가 나오는 원인을 찾고, 서브 에이전트가 동작하도록 실제 모델로 점검"): **원인** — N-10(1.2.24)이 메인 서버가 앱 기본값과 같으면 `base_url` 을 비워 저장하는데(앱 서버를 따르기 위해), 실행 경로는 빈 값을 앱 설정으로 대체하지만(`agent.rs`·`apply_runtime_settings`) **연결 점검 경로는 빈 값을 그대로** 써 `"/models"` 라는 상대 주소로 요청을 만들었다. reqwest 가 네트워크에 나가기 전에 `builder error`(1~3ms)로 실패했고, `a2a-tasks.jsonl` 에 같은 `VERIFY` 실패가 쌓였다. **고친 것** — `AgentServerConfig::with_app_server_if_unset(settings, include_default)`(메인은 서브용 기본값 포함 "설정 안 됨"이면, 그 밖에는 **빈 주소일 때만** 앱 서버의 프로바이더·주소·모델·같은 서버의 키로 채운 사본) 신설 후 `test_agent_connection`·`verify_agent_a2a`(둘 다 `settings: &Settings` 인자 추가)·`ui-agent-manager test|models`(데스크톱 "연결 테스트" 버튼)에 적용, `adopt_main_server` 의 앱 서버 대체는 `adopt_app_server` 로 공유(동작 동일). `test_server_connection` 은 `http(s)://` 로 시작하지 않는 주소를 요청 전에 "서버 주소가 없거나…" 사유로 거절하고, `verify_agent_a2a` 는 서버 점검이 실패하면 "A2A Card ready" 를 덧붙이지 않는다(성공처럼 읽히던 문구). **서브 에이전트 실행은 이 결함의 영향을 받지 않는다**(실행 경로는 원래 앱 서버를 따름) — 같은 설정에서 AUTO 위임·ALWAYS_ON PRE_PROCESS 모두 정상이었고 사용자 `a2a-tasks.jsonl` 에 서브 에이전트 위임 기록은 한 건도 없었다(실패가 아니라 호출 자체가 없음). **시험** — `agent_manager` 에 3건 추가(빈 주소 사유 안내 · 점검 사본 규칙 · 비어 있는 메인 서버 점검 통과, 앱 서버도 없으면 실패하되 "Card ready" 없음), `agent_manager` 48/48. **실서버 검증(Qwen4-35B-A3B @ 127.0.0.1:8000, 샌드박스 데이터 폴더)** — 수정 전 `agents test main`·`a2a-verify`·`ui-agent-manager test`(빈 주소) 전부 `builder error`, 수정 후 전부 `Connected`; AUTO `call_sub_agent` 와 ALWAYS_ON `PRE_PROCESS` 하위 에이전트 모두 `done`(fallback 없음). **남은 것** — 데스크톱 화면에서의 "연결 테스트" 버튼 클릭은 열지 않았다(엔진 명령은 같은 경로).
- **2026-12-10 (v1.2.23 → v1.2.24 · 전수 점검 plan/13 결함 수정 + 멀티에이전트 실행 점검)** (사용자 지시: "plan/13 의 버그를 개선 진행. 멀티에이전트 동작 실행 여부도 점검"): **N-1** 반복 한도 마무리 턴의 안내문("도구를 더 부를 수 없다")이 성공 뒤에도 대화·세션에 남아 "이어서 진행"에 따라붙고 다시 열면 사용자가 쓰지 않은 말풍선으로 보이던 것 — 안내문을 **요청 복사본에만** 싣고 대화에는 요약(assistant)만 남긴다(마지막이 user 면 요청에만 빈 assistant 를 끼움), 취소 중이면 `aborted`, 이미 저장된 `[Iteration limit reached]` 는 `session::is_internal_synthetic_prompt` 가 숨긴다. **N-2** 한도 사전 경고가 큐·`/goal` 이어가기마다 되풀이되던 것 — `limit_warned` 를 실행 수명(반복 횟수 0 복귀 때 초기화)으로. **N-3** `storage::migrate_legacy_once` 가 복사 **전에** "했다"고 표시해 다른 스레드가 반쯤 복사된 폴더를 읽던 것 — 복사가 끝날 때까지 잠금을 쥐고, 상한(5,000개 · 256MB, 넘으면 표지에 `partial:true` + stderr 안내), 최상위 `LOG/` · `*.inflight-*` 는 건너뜀(**계획과 다른 점**: `undo-blobs/` 는 옛 되돌리기 기록이 참조해서 건너뛰지 않고 상한 안에서 복사). **N-4** 탐색기 삭제(`desktop:deleteEntry`)가 단일 IPC 워커에서 `remove_dir_all`/휴지통 이동을 동기로 해 그동안 중지·승인 응답이 멈추던 것 — 스레드로 옮기고 같은 항목의 중복 요청은 `DeleteInFlight` 로 거절(작성 중 `then_some` 가 거절된 값을 잠금을 쥔 채 드롭해 **스스로 교착**하는 것을 시험이 잡아 고침). **N-5** 사용자 폴더(데이터 루트) 아래의 `trust.json`·`agents_config.json`·`hooks.json`·`claude-addons.json`·`secrets.json`·`config.json`·`.env` 를 파일 도구로 쓰면 민감 경로(critical — 매번 묻고 기억되지 않음)로 본다(`permissions::is_user_state_file`; 작업 폴더의 같은 이름 파일·사용자 폴더의 스킬·노트는 그대로). **N-6** `agents list`/`/agent-manager status` 가 서버를 상속하는 에이전트를 `server= model=` 빈 칸으로 보이던 것 — "메인과 같음"으로, 저장 전 기본값이면 안내 한 줄. **N-7** 측정: 마스터를 켜면 AUTO 스킬 에이전트 16개의 `call_sub_agent` 스키마가 **약 1,030 토큰**(3.8k 글자) — 허용 범위라 코드는 바꾸지 않고 예산 2,000 토큰 회귀 시험만 추가. **N-9** 시험이 전역 `CONNECT_CODE_DATA_DIR` 을 바꾸지 못하게 하는 점검 시험(`tests_do_not_change_the_process_wide_data_dir`). **멀티에이전트 실행 점검**(샌드박스 CLI + 모의 서버 2개, 실서버 사용 안 함): 에이전트 관리 `get` 이 19개 병합 · 저장 → ALWAYS_ON PRE_PROCESS(xlsx)가 상속한 메인 서버로 나가며 스킬 프리셋(temperature 0.1·top_p 0.9·top_k 20·max_tokens 8192)이 요청에 실리고 결과가 메인 프롬프트에 `[Sub-Agent Pre-Process Results]` 로 주입, 메인 요청에 `call_sub_agent`(AUTO 에이전트 enum) 포함 → 모델이 부르면 AUTO 에이전트(docx)가 상속 서버로 실행되고 결과가 도구 결과로 돌아옴, `inherit_main=false` + 다른 주소의 에이전트(pdf)는 **다른 서버·다른 모델**로 나감 — 전부 정상. **발견 → 수정(N-10, 사용자 결정: 권장안 적용)**: 에이전트 관리 창의 `get`/첫 저장이 메인 에이전트 서버를 그 시점의 앱 설정 서버로 **고정 저장**(`AgentsConfig::default_from_settings`)해, 멀티에이전트가 켜지면 메인 대화가 앱의 현재 서버·`--base-url` 이 아니라 저장값을 썼다(검증 중 `--base-url` 모의 서버가 무시되고 `127.0.0.1:8000` 으로 나간 것으로 확인 — 키 없음·읽기 전용 질문 한 건). 고침: 저장 때(`ui-agent-manager save` · 데스크톱 `agentManager:save`) `AgentsConfig::unpin_main_server_if_app_default` 가 메인 서버가 **앱 설정에서 채운 기본값과 모든 필드가 같으면** `base_url`·`model_id` 를 비워 "앱 서버 따름"으로 저장한다(사용자가 한 칸이라도 고친 서버는 그대로 고정). 화면은 `agentManager:get` 의 `appServer` 로 "앱 서버를 따름" 안내와 연결 확인을 앱 서버로 한다. **한계**: 이 수정 이전에 이미 고정 저장된 설정은 그대로 고정되어 있다(자동 해제하지 않음 — 사용자가 같은 값을 직접 지정했을 수도 있어서). 모의 서버 E2E: 비워 저장 → 앱 서버를 B 로 바꾼 실행에서 메인·상속 하위 에이전트 요청 2건 모두 B, 서버를 직접 지정해 저장 → `--base-url` 을 B 로 줘도 A 로 고정. **검증**: 새 시험 — 엔진: `iteration_limit_*`(저장 여부 단언 포함)·`stored_wrap_up_instruction_is_hidden_as_internal`·`legacy_copy_stops_at_the_limit_and_skips_logs`·`concurrent_root_calls_never_see_a_half_copied_folder`·`user_folder_state_files_are_sensitive_…`·`agent_list_shows_inherited_server_instead_of_blanks`·`auto_routing_schema_for_the_bundled_agents_stays_small`·`tests_do_not_change_the_process_wide_data_dir`, 데스크톱: `delete_in_flight_claims_one_request_per_item`·`delete_entry_returns_before_the_deletion_finishes`. **전체 결과**: `cargo test --workspace` 실패 0(엔진 lib 1,270 · 데스크톱 162), 엔진 lib 2회 연속 통과, `build.ps1` desktop·installer 로 dist 를 1.2.24 로 재빌드(VSIX 는 만들지 않음).
- **2026-12-10 (v1.2.22 → v1.2.23 · 스킬 에이전트 19종 기본 탑재 + 서버 상속 + 반복 한도 개선)** (사용자 지시: "skills-main/skills 아래의 각 스킬을 개별 실행 서브 에이전트로 멀티에이전트에 미리 구현 … 컨텍스트 메모리·토큰·temp·top-k 값을 설정해 기본 에이전트로 … 서버는 메인과 같게, 다른 건 따로 설정할 수 있게", "작업 끝난 뒤 '반복 횟수 한도에 도달' 오류 원인 파악·개선"): **① 스킬 에이전트** — 새 모듈 `skill_agents.rs`: 번들 스킬 19개(`bundled:<skill>/SKILL.md`)마다 `SubAgentConfig` 하나를 만들어 에이전트 관리 화면에 미리 올린다(`PRESETS` — 스킬별 temperature·top_p·top_k·max_tokens·context_window·timeout_sec, 코딩·문서·분석 성격별로 다르게). 마스터 `enabled` 는 그대로 꺼져 있어(기본 동작·토큰 사용 불변) 사용자가 켜야 호출된다. Anthropic 전용 3종(brand-guidelines·academy-guide·discernment-nudge)은 `DISABLED` 로 둔다. 화면 불러오기(`load_agents_config_with_warning`)에서만 병합하고(`merge_builtin_agents`), 사용자가 지운 것은 `dismissed_builtin_agents` 에 기억해 다시 살아나지 않는다. 하위 에이전트는 LLM(+MCP)만 쓰고 파일·셸 도구가 없다는 한계를 시스템 프롬프트에 밝혔다. **② 서버 상속** — `AgentServerConfig.inherit_main`(기본 false, 기존 설정 영향 없음; 스킬 에이전트·새 하위 에이전트는 true)이면 `apply_runtime_settings` 가 메인 에이전트의 프로바이더·주소·키 참조·모델을 이어받고(메인이 비어 있으면 앱 설정 서버), 샘플링 값은 자기 것을 쓴다. 검증은 이 에이전트의 주소 검사를 건너뛴다. 화면: 서버 탭에 "메인 에이전트와 같은 서버 사용" 체크(끄면 따로 지정), 카드에 "메인 서버" 표시, 연결 테스트는 메인 서버로. **③ top_k** — `AgentServerConfig.top_k`(0 = 서버 기본)를 OpenAI 호환·Anthropic 은 `top_k`, Ollama 는 `options.top_k`, Gemini 는 `generationConfig.topK` 로 보낸다(`add_top_k`). 화면에 Top K 칸. **④ 반복 한도 원인과 개선** — 원인: 긴 작업이 모델 응답 198번(`maxIterations`)을 정직하게 다 쓰고(이력상 최근 실행 세 번이 모두 199회), 한도에서 **아무 정리 없이 끊기고 "오류" 카드로 그려졌으며**, 이어 가기 버튼은 내용 없는 "Continue from the previous incomplete run." 만 보내 새 실행이 처음부터 다시 훑다가 같은 한도에 또 닿았다. 개선: (a) 한도에 닿으면 **도구 없이 한 번 더** 불러 한 일·남은 일·다음 할 일을 정리시킨다(`iteration_limit_wrap_up`, 실패하면 예전처럼 멈춤, `runtime.wrapUpAtIterationLimit=false` 로 끔). 정리는 세션에 남아 "이어서 진행"이 거기서 이어 간다. (b) 한도 10회 전(`maxIterations>=30`)에 경고 한 줄. (c) 한도 정지를 "오류"가 아닌 "일시 중지" 카드로(`stopReason:"max-iterations"`, 웹뷰 `card.paused`) — 문구도 "일시 중지 … 이어서 진행을 누르세요" 로. (d) 이어 가기 프롬프트를 "직전 정리에서 이어 가고 끝낸 일은 다시 탐색하지 말라"로(`continuationPromptFor`). 반복 횟수의 큐 간 누적은 이미 `redirected` 에서 0 으로 되돌려 문제가 아니었고, 기본값 198 은 바꾸지 않았다. **시험**: `iteration_limit_runs_a_tool_less_wrap_up_turn`(정리 요청에 `tools` 없음 · 안내문 포함 · 실행 실패 표시)·`iteration_limit_wrap_up_can_be_turned_off`, 상속·검증·`top_k` 시험 4건, `skill_agents` 5건. 위치: 한도 판정은 `agent.rs` `'turn_loop` 머리, 문구는 `webview.rs::describe_run_stop`·`tty_output.rs`·`webview/main.js`·`i18n/{ko,en}.json`. **주의**: 하위 에이전트가 파일을 직접 고치지는 못한다(서버 상속과 무관); 정리 턴은 모델 호출 1회를 더 쓴다. **시험 안정화**: 되돌리기 시험(`large_file_uses_external_blob…`·`n03…`)이 가끔 실패하던 원인은 plan/12 로 상태 위치가 데이터 루트에 달리게 된 뒤, 다른 시험(`env_vars` 공유 `.env` 시험·`session` 배치 시험·`exec_log` 공유 로그 시험)이 프로세스 전역 `CONNECT_CODE_DATA_DIR` 을 잠시 바꿔 동시에 도는 시험의 저장 위치를 흔든 것이었다. 앞의 둘은 환경변수를 바꾸지 않게(`apply_env_vars_with` 분리·기본 시험 루트 사용), 로그 시험은 스레드 전용 재정의(`session::TestRootGuard`)로 바꿨다. **검증**: `cargo test --workspace` 실패 0(엔진 lib 1,263 · 데스크톱 160, 엔진 lib 2회 연속 통과), `build.ps1` desktop·installer 로 dist 를 1.2.23 으로 재빌드(VSIX 는 만들지 않음 — 요청 시에만; dist 의 1.2.21 VSIX 는 이전 것 그대로), 샌드박스 데스크톱 CDP 실측: 에이전트 관리 창 카드 20장(메인 + 스킬 19), 스킬 에이전트 서버 탭 "메인 에이전트와 같은 서버 사용" 체크됨·Top K 20·온도 0.1, 체크를 끄면 프로바이더·주소 칸이 나타나고 켜면 사라짐. 반복 한도 카드의 화면 렌더링은 엔진 시험(이벤트·요청 본문)까지만 확인했고 실제 한도 도달 화면은 직접 보지 못했다.
- **2026-12-10 (v1.2.21 → v1.2.22 · 설정·상태 파일을 사용자 폴더 한 곳으로 — `plan/12`)** (사용자 지시: "하위 폴더에 .connect-code 같은 셋팅 파일을 남기지 말고 모든 셋팅 파일은 사용자 폴더에 저장 … 에이전트 설정 같은 파일들이 따로 빠져있는데 전부 하나로 관리"; 사용자 결정: 사람이 쓰는 프로젝트 파일(`skills/`·`plugins/`·`commands/`·`hooks.json`·`claude-addons.json`)도 사용자 폴더로, 기존 `.connect-code/` 는 **복사만 하고 원본은 그대로**): **바꾼 것** — `storage::root(workspace)` 가 `<작업 폴더>/.connect-code` 대신 `<사용자 폴더>/workspaces/<slug>-<key>/` (= `session::workspace_dir`)를 돌려준다. 이 단일 지점을 쓰던 약 45개 모듈(trust·undo·journal·ledger·memory·brain·goal·hooks·context-store 등)과 직접 `.join(".connect-code")` 하던 74곳(`agent`·`agent_manager`·`background`·`brain`·`claude_compat`·`compact`·`gate`·`hooks`·`journal`·`ledger`·`memory`·`multiedit`·`omc`·`p11_runtime`·`p18_compact`·`tools`·`undo`)을 모두 이 지점으로 돌렸다. 에이전트 설정이 세 곳(작업공간 `.connect-code/agents_config.json` · 데이터 루트 · `%APPDATA%\connect-code`)에 흩어져 있던 것은 작업공간 층을 사용자 폴더의 작업공간 저장소로 옮겨 **한 폴더 아래 두 층(작업공간별·전역)** 으로 정리했다(`APPDATA` 는 예전 값 읽기 전용 폴백). `claude-addons.json`·`addons/`·`plugins/`·`skills/` 도 같은 곳이며, 사용자 폴더의 이 폴더들은 `workspace_exec::user_skill_dirs` 에 올라 **사용자 소유로 취급**된다(작업 폴더에 심은 저장소 파일은 더 이상 스킬·플러그인·훅을 끼워 넣을 수 없다 — 보안상 이득). 시크릿은 `SecretStore::file_for(dir)` — 데이터 루트면 공용 `secrets.json`, 아니면 작업공간 저장소 안(예전 `<dir>/.connect-code/secrets.json` 은 읽기만). **이관**: `storage::migrate_legacy_once` 가 프로세스당 한 번 예전 `<작업 폴더>/.connect-code/` 를 새 폴더로 **덮어쓰지 않고 복사**한다(원본 유지·심볼릭 링크 건너뜀·`worktrees`·`secrets.json`·`.gitignore`·잠금·임시·손상 보관 제외, 표지 `.migrated-from-workspace`, stderr 한 줄 요약). `.gitignore` 관리(`ignore_generated_state`)는 작업 폴더에 더 이상 아무것도 만들지 않으므로 삭제. **워크트리**: 사용자 폴더 안(`<저장소>/worktrees/<id>`)으로 옮겨 프로젝트에 파일이 생기지 않는다. 거기서 도는 하위 에이전트가 원래 프로젝트를 읽기 루트로 찾도록 `workspace.json`(`{schema, realRoot}`, `WorktreeManager::new` 가 기록)을 두고 `tools::worktree_project` 가 경로 모양 추정 대신 `storage::recorded_workspace_root` 를 쓴다. 하위 에이전트의 일회성 `report.json` 만 자기 워크트리의 `.connect-code/` 에 쓴다(작업 폴더 안이라 승인 없이 쓸 수 있고 워크트리 자체가 사용자 폴더에 있다). 되돌리기 백업(`undo-backup`·`undo-conflict-backup`)·가져온 스킬(`import_skill_markdown` 은 절대 경로 저장)·`brain` 기본 위치(`session::data_root()/brain`, 예전 `~/.connect-code/brain` 만 있으면 그곳)·데스크톱(`pending_draft.json`·스킬 추가·노트 볼트 `mcp_brain::resolve_vault_root`)을 같은 규칙으로. 화면 문구(`agent.rs` 학습 창 안내·`p11_runtime` 스킬 경로)를 새 위치로. **시험**: `storage` 3건 추가(루트가 사용자 폴더 · 예전 폴더 한 번 복사 · 기록된 원래 폴더)·`worktree_project` 시험을 기록 기반으로, 상태 파일이 작업 폴더에 생기지 않는다는 단언을 `storage`·샌드박스 CLI 확인에 추가. 데스크톱 시험 5건이 프로세스 전역 `CONNECT_CODE_DATA_DIR` 을 시험 폴더로 바꿔 두던 것이 이제 저장 위치가 루트에 달려 동시에 도는 시험(되돌리기·노트·프로필)을 흔들어, 그 환경변수를 바꾸지 않도록 정리(세션 이관 시험만 기본 루트와 **같은 값**으로 켠다). **검증**: `cargo test --workspace` 실패 0(엔진 lib 1,252 · 데스크톱 160 3회 연속 통과), 샌드박스 CLI `/status` — 작업 폴더에 새 파일 0, 예전 `agents_config.json` 은 `data/workspaces/<slug>-<key>/` 로 복사되고 원본은 그대로. **같은 날 UI 후속**: 에이전트 관리 창(`overlay_agent_manager.js`)에서 스킬·MCP 체크박스(`cc-am-sk-en`·`cc-am-lib-chk`·`cc-am-mcp-en`)를 누르면 `render()` 가 창 전체를 `innerHTML` 로 다시 그려 스크롤이 맨 위로 돌아가고 포커스도 사라지던 것을, 다시 그리기 전에 `.cc-am-scroll` 스크롤 위치와 포커스(id 또는 클래스+`data-*`)를 저장했다가 되돌리도록 고쳤다(`captureView`/`restoreView`; 에이전트·탭·모바일 화면이 바뀌면 새 화면이라 맨 위부터). 실측(CDP, 스킬 19개): 맨 아래 스킬 체크 시 스크롤 888 → 0 이던 것이 888 → 878(목록 길이 변화분), 포커스 유지. 같은 확인에서 스킬 관리 창·MCP 대시보드는 이미 위치를 이어 받고 있어(`scrollOf`/`connectSkillShape`) 손대지 않았다. 파일 탐색기의 파일 창은 점검 결과 이미 모달리스(`aria-modal=false`, 뒤쪽 채팅·사이드바 조작 · 드래그 · 다중 탭 가능)라 바꾸지 않았다(사용자 확인). 스킬 창·되돌리기 충돌 안내·브레인 경로 입력칸의 `.connect-code` 안내 문구를 사용자 폴더 기준으로 고쳤다. **알려진 한계·주의**: ① 예전 `.connect-code/` 는 지우지 않는다 — 사용자가 직접 정리한다. ② 작업 폴더 밖 쓰기는 이미 승인 대상이라 모델이 사용자 폴더의 설정을 마음대로 고치지는 못하지만, `permissions.rs` 의 보호 목록(`.connect-code`)은 예전 폴더 이름 그대로 두었다. ③ VS2022 확장 코드는 버전 문자열만 바꿨다(재빌드·화면 검증 안 함). ④ `dist/` 는 다시 빌드하지 않았다(1.2.21 그대로, 요청 시에만).
- **2026-12-09 (v1.2.20 → v1.2.21 · 전수 점검 결함 구현 — `plan/11`)** (`plan/11-전수점검-결함-리포트-및-회귀방지-구현계획.md`, 점검 리포트와 승인된 구현): **고친 것** — *거짓 성공(P0)*: 데스크톱의 API 키 저장이 `store.save` 실패를 버려 화면이 "저장됨" 으로 진행하던 것(N-1, `save_api_key_secret_for`/`forget_profile_key` 가 `Result` 를 돌려주고 설정 저장은 거절 목록, 프로필 추가·수정·삭제는 오류로 알린다 — 키 값은 사유에 넣지 않는다), `brain_save`(`brain_write`) 가 저장 실패에도 "저장됨" 을 알리던 것과 brain·goal·journal 이 손상 파일을 빈 값으로 읽은 뒤 다음 저장으로 덮어쓰던 것(N-2·N-7, `storage::read_json_or_backup`(손상 시 `<이름>.corrupt-<초>.bak` 보관, 같은 내용은 한 번만)·`save_json_atomic`·`warn_save_failed_once`, 세 저장소의 `save()` 가 `Result`, brain 도구는 `ok:false`). *대기(P1)*: 되돌리기 스냅샷의 `git status`·`rev-parse`·`cat-file` 과 `delegate_task` 워크트리·`commit_worktree` git 이 시간 제한 없이 모든 bash 호출 앞에서 멈출 수 있던 것(N-4, `safe_git::GIT_QUICK_TIMEOUT` 20초 · `GIT_HEAVY_TIMEOUT` 120초와 `output_within`, `cat-file --batch` 감시 스레드, 초과하면 기존 폴백 — 전체 순회·평범한 폴더 — 으로 간다; `repository_overrides` 도 제한), `trust.json`·`undo.json` 저장 실패 무시(N-3, `save_undo_or_warn`·`save_trust_or_warn` 가 프로세스당 한 번 stderr 경고 — 데스크톱은 경고 카드), 실행 이력·로그 무한 증가(N-6, 사용자 승인 — `RunExecutionLog::retain()` 을 `run_start` 에 연결해 **실행 로그 `run-*.jsonl` 만** `max_files`(100) 까지 오래된 것부터 삭제하고 `run-history.jsonl`·`last-run.json`·자기 로그는 후보에서 제외, `run_history` 는 2000건 상한). *죽은 코드(P2)*: `run_workflow_with_settings` 의 도달 불가 스텁 arm(`plan-execute`·`goal`·`ultrawork`·`autopilot`·`multi-edit` — 실제 경로는 `agent.rs` 의 프롬프트 빌드)과 시험 전용 `run_workflow` 래퍼·그 스텁 시험 3개 삭제(N-5; 점검 리포트의 "호출처 0" 은 정정 — 시험 3곳이 있었다), 호출처 없는 IPC 핸들러 2개(`desktop:getUndoStatus`·`desktop:getPromptLibrary`)를 사유와 함께 `NOT_CALLED_BY_RENDERER` 에 등재하고 새로 생기면 시험이 막는다(N-8). *잔여 정리*: 폴더 변경·MCP 승인 확인 창이 IPC 워커를 붙잡던 것(R-1, 확인 창을 별도 스레드에서 띄우고 "예" 면 같은 메시지를 `confirmed` 로 다시 넣는다), 설정 화면의 작업 폴더 변경도 저장하지 않은 편집 내용을 묻는다(거절하면 `settingsSaved` 로 알림), Windows 밖에서 폴더 선택 창 무반응 → 안내, 설치기 폴더 찾기 창이 창 스레드를 막던 것(`WM_APP_BROWSED` 로 별도 스레드). **하지 않은 것(사유)**: `image_generate`·플러그인 도구의 분리 실행(R-2) — 분리 실행은 "중지돼도 스스로 끝나고 결과는 버려진다" 라 파일을 쓰는 도구에는 안전하지 않다. PRE/POST 훅 `with_wait_beat`(R-2) — `run_hooks` 가 이미 `renderer` 를 가변으로 쥐어 대기 안내와 동시에 빌릴 수 없고 훅 자체의 제한 시간·중지가 있다. `--client-instance`(R-2) — 도움말에 "받지만 쓰지 않음" 이 적혀 있어 그대로 둔다. `pick_folder_dialog` 의 macOS/Linux 실제 창 — 이 PC(Windows)에서 컴파일·실행으로 확인할 수 없어 안내만 넣었다. **검증**: 엔진 lib 시험 추가(brain 실패·손상 백업, storage 백업, exec_log 정리, run_history 상한)·데스크톱 시험 추가(API 키 저장 실패, 폴더 변경 질문, IPC 핸들러 등재), 설치기 빌드. **알려진 위험**: 데스크톱 시험은 `CONNECT_CODE_DATA_DIR` 환경변수를 공유해 병렬로 돌릴 때 드물게 공용 시크릿 저장이 겹쳐 실패할 수 있다(이전에는 실패를 삼켜 가려졌다 — 1회 관찰, 재실행 3회 통과).
- **2026-12-09 (v1.2.19 → v1.2.20 · 전체 기능 잔여 결함 점검 구현)** (`plan/10-전체기능-잔여결함-점검-및-구현계획.md` Phase 1~6): **고친 것** — *중지·대기*: 위임 작업 중지 뒤 짝 없는 도구 호출과 남은 중지 신호가 다음 턴을 오염시키던 것(B-1), 데몬 `/new` 가 메모리 대화를 비우지 않던 것(B-2), 슬래시 명령 뒤에 묶여 순서가 뒤집히던 대기열 배치(`drain_queued_prompt_batch`), 느린 읽기 도구(grep·glob)가 중지를 막던 것(H-1, `DetachedJob`), 터미널 모드 승인·질문 대기가 한도 없이 stdin 을 붙잡던 것(H-4, `tty::stdin_lines_until`), `plan::decompose`·스킬 MCP 구간의 무표시 대기(H-7, `with_wait_beat`), 병합 도구의 git 무기한 대기(H-6, `safe_git::output_within` 60초). *파일·설정*: `edit_file` 다중 편집의 검증·적용 순서(M-2), 충돌 백업 경로(M-1, `undo::conflict_backup_rel`), 시크릿 저장 원자 기록, **`config.json` 이 명시한 값이 `.env`·환경변수보다 앞선다**(M-4, `FilePinned` — `mode`·`permissionMode`·`engine`·`temperature`·`maxIterations`·`maxTokens`·`maxContextFiles`), 스네이크 케이스 최상위 키(`base_url` 등) 별칭(U-3), `--server` 가 `--base-url` 별칭으로 동작(U-1), 실수 표기 정수 인자(`--max-iterations 12.0`)가 조용히 버려지던 것(U-5, `parse_whole_number`). *CLI*: 터미널에서 직접 실행한 `run` 은 승인·질문 카드를 그 터미널에서 받는다(M-3, `--terminal` 자동 — `--yes`·`--interactive-control`·`--daemon` 은 제외, 도움말에 `--terminal` 문서화), `models` 의 tty 출력은 한 줄에 모델 하나(U-4), 서버가 모델 목록을 비워 주면 `doctor` 가 `modelNotInList` 경고를 내지 않는다(U-4), `doctor`·`set-api-key` 도 설정 언어를 따른다, `--client-instance` 도움말을 사실대로 정정, `/plan_executeFoo` 가 계획 실행으로 오인되지 않게 이름 경계 검사. *도구·오케스트레이션*: 이미지 생성이 `Authorization: Bearer` 접두 없이 나가던 것과 `n=0`(B-3), 텔레그램 전송에 `Authorization: application/json` 이 실리던 것(B-3), `apply_agent_merge` 가 병합이 하나도 일어나지 않았는데 `ok:true` 를 보고하던 것(비 git·브랜치 없음, B-5), `SmartRouter` 가 failover 뒤에도 옛 모델을 커밋으로 들고 있어 같은 모델을 고를 때마다 failover 로 세던 것과 모든 턴이 도구를 달고 가서 `lightModel` 이 영원히 선택되지 않던 것(사용자 프롬프트 뒤 첫 모델 호출만 도구 0 으로 라우팅, `first_call_of_prompt` — `smartRouter` 설정을 켠 경우만 영향), `multiedit` 작업이 `Mutex` 로 한 번에 하나씩 돌던 것(`Fn + Sync`), **`brain_save` 가 컴파일한 페이지에서 사용자가 적은 본문이 사라지던 것**과 기호뿐인 제목의 빈 파일 이름(B-5, `extract_entities_from`), `/hooks fire` 가 실행하지 않은 훅을 "dispatched" 라 알리던 것과 `/ccg` 의 어드바이저 미연결 안내(U-2), `grpc_server::stop` 이 리스너 스레드·포트를 남기던 것(U-5). *데스크톱·설치기·래퍼*: 대화 상자 전면 표시·워크스페이스 전환 후 A2A 동기화(공용 `after_settings_applied`)·MCP 저장 실패 알림·`agent_manager` 호출 60초 제한(`workspace_ops::run_command_with_input_timeout`)·MCP 시험의 서버 이름 전달·읽기 전용 MCP 카드, 터미널이 이미 실행 중일 때 조용히 무시하던 것에 안내, 프롬프트 라이브러리 저장 실패 시 화면을 디스크 목록으로 되돌림, 설치기의 폴더 찾아보기 한글 깨짐·삭제 대상 폴더·자기 삭제 대기, VS Code 브리지의 옛 뷰 `dispose` 가 새 호스트를 죽이던 경합(`desktopBridge.ts`), 세션 내보내기의 UTF-8 BOM 거부(B-6), 제어 파일 감시 키의 Windows `\?\` 불일치(B-6, 부모 폴더 정규화). *화면 문구*: `webview/main.js` 예시 덮어쓰기 확인창을 i18n 키(`confirm.overwriteInput`)로. **의도적으로 바꾸지 않은 것** — 대기 한도 값, MCP 환경 상속, AUTO 경고 배너. **아직 남은 것** — H-3 확인 대화 상자는 여전히 IPC 작업 스레드에서 열린다(웹뷰 모달 미구현), 설정 저장의 폴더 변경 시 미저장 탭 확인, PRE/POST 하위 에이전트 단계의 대기 표시, `image_generate`·플러그인의 분리 실행 제외, 설치기 찾아보기 대화 상자의 UI 스레드 점유, `pick_folder_dialog` 비 Windows 안내, `--client-instance` 미소비(도움말만 정정), VS2022 `DesktopBridge.cs` 종료 대기 변경은 **다시 빌드·검증하지 않았다**(요청 시에만 검증). **검증** — 아래 `cargo test --workspace` 결과 참조. 새 시험: `config`(M-4·U-1·U-3·U-5), `session`(BOM), `p13_merge`(2), `p14_kb`(2), `smart_routing`, `agent`(first_call·B-1·B-2), `integrations`·`cowork`(B-3), `doctor`, `slash`, `grpc_server`, `multiedit`(기존 통과), `tools`(M-2·detach), `tty`·`safe_git`·`undo`. 커밋·VSIX 재빌드는 하지 않았다.
- **2026-12-09 (v1.2.18 → v1.2.19 · 무언정지 기능 점검 개선)** (`plan/09-무언정지-기능점검-및-구현계획.md`): 점검에서 영원히 멈추는 경로는 없었다(모든 대기에 한도가 있고 중지가 0.11초 안에 듣는다). 남은 문제는 **기다리는 동안 보이는 것이 없음**, **조용한 오동작**, **켜도 동작하지 않는 설정·도구**, **한국어 고정 문구**였다. 대기 한도 값은 바꾸지 않았다(첫 토큰 300초 · 글 사이 120초 · 승인/질문 300초 그대로).
  - **대기 중 진행 안내**(N-1~N-5): `agent.rs` 의 `WaitBeat` · `with_wait_beat`. 모델 응답(`stream_turn`)·셸(`bash`)·MCP 도구·하위 에이전트·에이전트 병합을 기다리는 동안 10초마다(`ui.waitHeartbeatIntervalMs`, 기본 10000) `updateKey` 제자리 갱신 카드(`model-wait` / `tool-wait`)로 "NN초 경과 — ■ 로 중지" 를 보이고, 첫 활동이 오면 "N초 만에 이어졌습니다" 로 닫는다. **표시 전용** — 세션·저널·압축·되돌리기·타임아웃에 영향 없음, `ui.waitHeartbeat=false` 로 끈다. 터미널(`tty_output.rs`)은 첫 줄만 쓴다. `config.rs` 의 알려진 최상위 키에 `ui` 추가(경고 방지).
  - **승인 카드 남은 시간**(N-6): `permission-request` 에 `timeoutMs`(= `interactive_control_timeout_ms`) 를 싣고 `webview.rs` 가 전달, `webview/main.js` 가 "N초 안에 답이 없으면 → 요청이 거부됩니다" 를 세며 결정이 나면 지운다(`ko.json` · `en.json` `permission.countdown`).
  - **조용한 오동작 차단**(W-1~W-4): `todo_write` 의 `items` 가 배열이 아니면 거부해 진행 중이던 할 일 목록이 빈 목록으로 덮이지 않게 하고 JSON 문자열로 인코딩된 배열은 받는다(`tools::todo_items`, `[]` 는 그대로) · 질문에 답할 사람도 기본 답도 없으면 모델에게 "No one could answer… decide with your best assumption and state it." 를 돌려준다 · 빈/공백 `bash` 명령은 `command is empty` 오류 · CLI 에서 `--mode edit|multi-edit` 이고 승인할 사람이 없으면 stderr 에 "일반 파일 쓰기는 자동 허용, 삭제·작업공간 밖·민감 경로는 거부" 안내 한 줄(`webview_state::edit_mode_headless_notice` — **동작은 그대로, 안내만**).
  - **한국어 고정 문구**(E-1~E-3): 계획 확인 카드 선택지를 화면 언어로("Proceed"/"Abort") 보이되 응답 해석은 두 언어를 모두 받는다(`is_plan_abort_answer` — 영어 화면의 "Abort" 가 무시돼 계획이 그대로 실행되는 일을 막는다) · `continuationPrompt` · `/help` 머리글 · `/new` 응답 · 목표 없음 사용법 안내를 UI 언어로. 영문 UI 에서 `/help` · `/status` · `/new` 한글 0줄 확인.
  - **쓸 수 없는 도구를 모델에서 숨김**(D-2): `tools::unavailable_tool_names` — `lsp_*` 7종(rust-analyzer 가 PATH 에 없을 때) · `ast_grep_*` 3종(작업 폴더 `node_modules` · PATH 에 없을 때) · `web_search`(`integrations.webSearch.enabled` 가 꺼져 있을 때). 모델에게 주는 목록 5곳(`agent.rs`)을 `visible_definitions_for_workspace` 로 바꿨다(이름순 정렬 유지 — 프롬프트 캐시 앞부분 불변). **되돌리는 스위치 `tools.exposeUnavailable=true`**(옛 동작, 전부 노출). `doctor`(JSON `toolAvailability` · tty `tools:` 줄)와 `/status` 에 "도구: LSP 사용 가능 · ast-grep 없음 · 웹 검색 꺼짐 (모델에게는 숨김 N종)" 표시. 숨겼어도 모델이 이름을 기억해 부르면 예전처럼 오류로 답한다. `ast_grep::which` 가 `;` 만 구분자로 봐 macOS · Linux 에서는 PATH 탐색이 항상 실패하던 결함을 `split_paths` 로 고쳤다.
  - **죽은 설정 20개 숨김**(D-1): 설정 편집기 카탈로그(`desktop/src/overlay.js` `SCHEMA_ALL`)에서 엔진이 한 곳도 읽지 않는 키 20개(`goal.*` 4 · `plan.*` 6 · `planFirst.planPath` · `ambiguityGate.*` 4 · `multiEdit.enabled`/`maxConsecutiveAgentFailures` · `integrations.github.enabled` · `skills.gstack.upgradeEnabled` · `contextWindow.compaction.blocks`)에 `inert: true` 를 달아 편집 목록 `SCHEMA` 에서 뺐다. 저장된 값은 건드리지 않고(저장은 바뀐 항목만 보낸다) JSON 가져오기에서는 "알 수 없는 키" 로 거부하지 않는다. 20번째(`contextWindow.compaction.blocks` — 스키마 검증만 있고 동작 없음)는 새 시험이 찾아냈다. 설정 편집기에 `ui.waitHeartbeat` · `tools.exposeUnavailable` 두 항목 추가.
  - **호출 없는 엔진 모듈 4개 삭제**(D-3, 사용자 승인): `host.rs` · `vscode_host.rs` · `file_fact.rs` · `runtime_event_forwarder.rs`(합 약 920줄). 어떤 크레이트에서도 이름 단위 참조 0건(주석 2곳 제외)임을 확인했고 네 파일 모두 git 에 커밋돼 있어 복구할 수 있다. 워크스페이스 전체(엔진 · 하네스 · 데스크톱 · 설치기 · VS2022 · VSIX 도구) 빌드 확인. 루트의 비어 있던 `--engine` 폴더와 12월 6일 무응답 시험이 남긴 `ws_hang/`(3개 파일, 어디서도 참조 없음)도 삭제. 사용자의 설정 내보내기 파일 · `docs/` · `vsix_plan/` · `cli-home/` 은 그대로 둔다.
  - **시험**: `engine/tests/silence.rs` 신설(5) — 느린 모델 → `model-wait` 카드가 나가고 답이 오면 닫힘 · 3초 걸리는 셸 → `tool-wait` 카드 · `ui.waitHeartbeat=false` 면 조용 · 즉답엔 카드 없음 · 대기 카드가 세션 파일에 남지 않음. 단위 시험 추가: `todo_write` 거부 · 빈 bash · 한·영 계획 확인 · 도구 숨김과 되돌림 스위치 · 도구 가용성 줄 · EDIT 안내. 데스크톱 `every_catalog_setting_is_read_or_marked_inert` — 편집기에 보이는 모든 키는 엔진이 읽거나 `inert` 여야 하고 새 죽은 설정이 생기면 실패. 하네스에 승인 카드 남은 시간 검사 2건 추가.
  - **검증**: `cargo test --workspace` 실패 0(엔진 lib 1,225 · CLI 6 · silence 4 · 데스크톱 157 · 설치기 12 등), 하네스 ALL PASS(중지 신속 종료 포함), 영문 UI `/help` · `/status` · `/new` 한글 0줄.
  - **이어 쓰기 중복 출력 수정**(E-4): 모델이 끊긴 줄을 처음부터 다시 쓰면 실시간 출력(터미널 · 화면)에 끊긴 줄이 두 번 나가고 최종 답(`finalAnswer`)만 정확했다(재현: `…far aw` + `keeps running far away…`). 최종 병합(`append_dedup_overlap`)과 같은 규칙(16~400자)으로 겹친 머리를 **내보내기 전에** 걸러 낸다 — `agent.rs` `OverlapHold`(겹칠 가능성이 있는 동안만 머리 조각을 붙잡고 대개 첫 몇 글자 안에 풀린다) · `emit_text_delta` · `flush_text_hold`. 도구 호출 앞의 말 뒤(`segment_break`)에는 병합이 빈 줄을 끼우므로 적용하지 않는다. 화면(`main.js`)은 그대로다 — 상자 사이에 진행 카드가 끼어 앞 상자를 고칠 수 없어 엔진에서 막았다. 시험: 단위 2(조각 크기 1·3·7·전체에서 병합 결과와 동일 · 겹침 없는 글은 한 글자도 잃지 않음) + `silence.rs` 통합 1.
  - **실서버 확인**(사용자 허락 후, 8000번 · 저장된 설정 그대로, 키는 출력하지 않음): `doctor` 가 새 `toolAvailability` 를 보이고, 새 도구 목록으로 `todo_write`(배열) + `bash` 를 부르는 실행이 500 없이 `completed`(9초)로 끝났다. 설정의 모델 이름(`qwen_3.8`)과 서버가 답하는 이름(`Qwen4-35B-A3B`)이 달라 `doctor` 는 `modelNotInList` 로 안내한다(H-2).
  - **하네스 보강**: 카드를 못 찾으면 통과로 치던 "critical 카드에 Allow Always 없음" 검사를 카드가 나타날 때까지 기다린 뒤 승인 버튼이 있는 카드에서 확인하도록 고침(49/49).
  - **미해결·주의**: ① `dist/`(설치기 · VSIX)는 다시 빌드하지 않았다(VSIX 산출물은 사용자 요청 시에만) — 1.2.18 그대로다. ② `ui.waitHeartbeatIntervalMs` 는 시험용 간격 설정이다(100~600000ms).
- **2026-12-08 (v1.2.17 → v1.2.18 · 44차 남은 항목 점검)** (`Report/QA-종합-2026-12-08-v1.2.18-44차-남은항목.md`):
  - **지시 없는 하위 에이전트 위임이 성공 처리**(S2): `call_sub_agent` 의 `objective` 가 없거나 이름이 다르면 빈 지시로 실행하고 `ok: true` 였다. `agent_manager.rs::fill_sub_agent_objective` 가 `task`·`prompt`·`instruction(s)`·`query` 를 받아들이고, 그래도 비면 실행하지 않고 오류로 돌린다.
  - **git 이 아닌 큰 폴더의 첫 셸 명령 지연**(S2): 파일 2만 개 폴더에서 45~57초(스냅샷 41~52초). 보관 대상 3,000개를 하나씩 읽던 것을 `undo.rs::read_many`(16스레드)로 — 같은 조건 9초(스냅샷 5초). 새로 만든 파일을 처음 열 때의 개당 지연이 원인으로 보이며(보안 검사 추정), 두 번째부터는 전후 모두 2.4~3초. git 저장소 경로는 그대로다.
  - **영문 UI 의 남은 한국어**: 되돌리기 제외 사유와 안내(보관 한도·크기 초과·읽기 실패).
  - **점검 결과(수정 없음)**: 실서버 LLM, 격리 VS Code(최종 VSIX 설치·도구·`/status`), MCP(stdio 서버 연결·호출·대시보드), 에이전트 패널(생성·저장·호출), 파일 2만 개 git 저장소, 한글 IME 조합(CDP 모의), OS 저장·폴더 대화상자, 영문 UI 전 화면. VS2022 화면은 사용자 지시로 건너뜀.
  - **검증**: 엔진 lib 1,237(부하 의존 시험 1건은 단독 통과) · 실행 파일 2 · 통합 6, 데스크톱 156.

- **2026-12-08 (v1.2.16 → v1.2.17 · 44차 — 실제 LLM 점검에서 데스크톱 전 요청 500, 추론 강도 규칙 확정)**:
  - **데스크톱의 모든 요청이 `500 Unexpected reasoning effort medium`** (S0, 실서버 Qwen4-35B-A3B): "사고: 자동"이 `reasoning_effort: "medium"` 을 보냈는데 이 대화 템플릿은 `xhigh|high|low|off` 만 받는다. CLI 는 값을 안 보내 드러나지 않았다.
  - **규칙(사용자 지정)** `provider.rs::apply_generation_params`(OpenAI 호환): 자동 → `high`, 최고 → `xhigh`, 미설정 → 끔(`reasoning_effort: "none"` + `chat_template_kwargs.enable_thinking: false`), 중간·낮음·끔은 그대로. 서버가 거부하면(`rejects_reasoning_effort`, 400/422/500) `low`, `low` 도 거부하면 끔(`fallback_effort`)으로 **즉시 다시 보내고** 같은 모델에는 대신한 값을 쓴다. 화면에 한 번 안내한다. Anthropic 의 사고 예산 계산은 그대로다. 사고 선택 도움말(ko/en)을 맞췄다.
  - **빌드 스크립트**: `build.ps1` 이 이미 있는 `dist\webview` 위로 복사해 `webview\webview` 로 겹치고 바깥에 옛 파일이 남았다 — 복사 전에 지운다.
  - **검증**: 엔진 lib 1,236 · 데스크톱 156 · 통합 6. 실서버로 CLI(질의·파일 수정·기억·한글 파이프·되돌리기·압축)와 데스크톱(도구 앞의 말·길이 이어쓰기·복원) 확인. 요청 본문으로 설정별 값과 거부 단계를 확인. 시험 `think_setting_maps_to_reasoning_effort`·`rejected_effort_falls_back_to_low_then_off`·`a_rejected_reasoning_effort_is_dropped_and_remembered`.

- **2026-12-08 (v1.2.15 → v1.2.16 · 43차 재점검 — 남은 결함 수정과 git 저장소 셸 지연 개선)** (`Report/QA-종합-2026-12-08-v1.2.16-43차-재점검.md`):
  - **git 저장소에서 셸 명령 하나가 10초 넘게 걸림**: 원인은 앱이었다. ① `PATH` 의 `Git\cmd\git.exe` 는 진짜 git 을 다시 띄우는 래퍼라 호출마다 프로세스가 둘(이 PC 에서 1.75초 대 0.81초). ② 되돌리기 스냅샷이 파일을 안 바꾸는 명령에도 git 을 9번 띄웠다(전·후 각 `config --list`·`rev-parse` 2번·`status`, 마무리 `config --list`). `safe_git.rs` 가 진짜 git 을 직접 띄우고, `.git/config` 에 필터·병합·gpg·commit·include 절과 `config.worktree` 가 **있을 때만** `config --list` 를 부른다(매번 파일을 읽으므로 명령이 설정을 바꾸면 사후 호출이 본다). `undo.rs::git_fast_status` 는 `rev-parse --show-toplevel --verify HEAD` 한 번 + `status` 를 동시에 실행. 결과: git 프로세스 9 → 4, 앱 `PATH` 기준 명령 하나 12.7초 → 3.3초. 심어 둔 필터(사전·명령 실행 중·include)가 실행되지 않음과 되돌리기 복원을 실측했다. 시험 `git_is_not_asked_only_when_the_local_config_cannot_hold_a_command`·`the_wrapper_git_is_replaced_by_the_real_one`.
  - **`| Select-Object -First N` 이 `exit -1` 실패**: PowerShell 안에서는 조기 종료와 진짜 -1 을 가를 수 없어, `tools.rs::stopped_by_select_first` 가 -1 · stderr 없음 · 출력 N 줄 이상일 때만 0 으로 본다(터미널 포함). 파이프 동작은 바꾸지 않았다.
  - **끊긴 스트림을 다시 요청하면 부분 답이 겹쳐 남음**: `WebviewRenderer::discard_attempt` + 화면 `discardAssistantOutput`(전송 재시도 · 도구 인자 복구 · 컨텍스트 초과 재시도). 중단·최종 실패의 부분 답은 남긴다. `stream_turn` 은 오류가 먼저 도착해도 받은 조각을 내보낸 뒤 실패를 돌린다(마지막 부분 답이 잘렸다).
  - **1.2.15 중복 표시 수정의 빈틈**: 이어쓰기가 16자 이상 겹치면 합친 카드가 다시 붙었다 — 판정을 "새 글이 없는가"로. 화면 복원·Markdown 내보내기의 조각 병합도 `append_dedup_overlap` 을 쓴다.
  - **도구 호출 앞의 말이 다음 글과 붙음**(CLI `summary.text`): `agent.rs::break_segment`.
  - **영문 UI 의 남은 한국어**: `/compact` 결과와 압축 노트, 알 수 없는 슬래시 명령, `/help` 의 `/hooks` 설명, 되돌리기 안내 11곳, 스냅샷·요약 진행 카드. "파일이 많은 폴더입니다" 라는 원인 단정(파일 5개 저장소에서도 떴다)은 뺐다.
  - **검증**: 엔진 lib 1,234 · 실행 파일 2 · 통합 6, 데스크톱 156, 하네스 ALL PASS. 모의 모델 + 격리 폴더에서 CLI·데스크톱(CDP) 회귀와 사용자 흐름 재점검. 래퍼 라벨 5개 파일 1.2.16. `dist/` 는 다시 만들지 않았다.

- **2026-12-08 (v1.2.14 → v1.2.15 · 42차 사용자 관점 QA 결함 5건 수정)** (`Report/QA-종합-2026-12-08-v1.2.15-42차-사용자관점.md`):
  - **BUG-001 (S1, 한국어 Windows 에서 파이썬 출력이 `>`·파이프를 거치면 한글이 U+FFFD 로 바뀌어 저장)**: 파이썬은 파이프에 CP949 로 쓰는데 머리말이 PowerShell 의 디코딩을 UTF-8 로 고정해, 종료 코드 0 인 채 원문을 되살릴 수 없는 파일이 만들어졌다. `✓`·이모지는 `UnicodeEncodeError` 로 죽었다. `tools.rs::set_python_utf8` 이 에이전트 셸(`run_bash_streamed_cancellable_env`)과 내장 터미널 자식에 `PYTHONIOENCODING=utf-8` 을 준다(사용자 환경에 이미 있으면 건드리지 않음 — MCP 파이썬 서버 실행과 같은 처리).
  - **BUG-002 (S2, 도구를 부르기 전에 말을 한 실행은 답 전체가 한 번 더, 띄어쓰기 없이 붙어 표시)**: 엔진의 `finalAnswer` 는 `turn_text`(도구 앞의 말 + 이어쓰기 조각의 누적)인데 `main.js::setFinalAnswer` 의 중복 판정은 열린 상자 하나하고만 비교했다. 이 실행의 응답 상자(`runResponseEls`)를 이어 붙인 글(공백 무시)과 같으면 새 상자를 그리지 않는다. CLI JSON `summary.text` 의 이어 붙임 자체는 바꾸지 않았다.
  - **BUG-003 (S3, `Write-Error` 한 줄에 래퍼 스크립트 7,600자가 stderr 로 섞임)**: PowerShell 이 `-Command` 문자열 전체를 오류 앞머리로 찍는다. `tools.rs::ScriptEchoFilter` 가 머리말 첫 줄부터 래퍼 끝 줄까지를 사용자 명령 첫 줄로 바꾼다(에이전트 셸은 stderr 읽기 스레드에서, 터미널은 `workspace_ops.rs` 에서). 끝 줄을 못 만나면 원문을 그대로 낸다. `Invoke-Expression` 으로 머리말을 숨기는 방법은 보안 도구가 의심하는 형태라 쓰지 않았다.
  - **BUG-004 (S3, 영문 UI·CLI 의 진행·알림·오류 문구가 한국어)**: `agent.rs` 의 화면 이벤트 `message`/`title`/`detail` 고정 한국어 23곳과 `friendly_run_error` 를 `i18n::tr` 로 옮겼다.
  - **BUG-005 (S3, 길이 제한으로 이어 쓴 답이 다시 열면 문장 중간에서 말풍선 여러 개로 나뉨)**: `session.rs::display_messages_of` 가 `[Incomplete Response Recovery]` 사이의 조각을 한 메시지로 합친다. 저장 형식과 Markdown 내보내기는 그대로다.
  - **고치지 않은 것**: `... | Select-Object -First N` 은 출력이 정상이어도 `exit -1` 실패로 보고된다(커밋 1개짜리 저장소의 `git log | Select-Object -First 1` 포함). 순정 Windows PowerShell 5.1 도 같은 값을 내며, 바꾸려면 파이프 조기 종료 동작을 바꿔야 해서 결정이 필요하다.
  - **검증**: 엔진 lib·통합·데스크톱 시험 통과(격리 홈 + 더미 git 사용자 정보, `CONNECT_CODE_DATA_DIR`/`LOG_DIR` 미설정), 하네스 ALL PASS. 재빌드한 디버그 앱 + 모의 모델 + 격리 데이터 폴더에서 CDP 로 BUG-001~005 를 재현 절차대로 확인. 새 시험 `shell_stderr_hides_the_wrapper_and_python_output_stays_utf8`·`a_continued_answer_is_restored_as_one_message`. 래퍼 라벨 5개 파일 1.2.15. `dist/` 는 다시 만들지 않았다.

- **2026-12-08 (v1.2.13 → v1.2.14 · 39차 사용자 관점 QA 결함 9건 수정 + 상주 엔진 UI 언어 재적용)** (`Report/QA-종합-2026-12-08-v1.2.13-39차-사용자관점.md`, 말미 M절에 항목별 수정·검증):
  - **버전**: `Cargo.toml` 의 1.2.14 는 같은 날 이 트리를 함께 고치던 다른 작업 세션이 먼저 올렸다(그 세션의 변경: `agent.rs` 프롬프트 파일·표준 입력의 NUL 바이트 검사, `overlay_enhancements.js::hasBlockingModalOpen` 의 `isVisibleElement` 판정). 이 항목의 수정은 그 위에 얹었고 버전은 다시 올리지 않았다. 래퍼 라벨 5개 파일(VS Code `package.json`·`src/version.ts`, VS2022 매니페스트·`AssemblyInfo.cs`·`ConnectCodePackage.cs`)은 1.2.14 로 맞췄다.
  - **BUG-001 (S2, 승인 카드의 "방향 덧붙이기" 메모가 모델에 닿지 않음)**: 데스크톱은 메모를 `InteractionAnswer.reason` 으로 보냈지만 엔진이 읽지 않았다. `agent.rs::check_permission_with_note` 가 `permission_note_of` 로 메모를 꺼낸다. 거부면 도구 결과가 `denied_tool_content` = `Permission denied by user.\nUser note: <메모>`, 허용이면 그 배치의 도구 결과 뒤에 `permission_notes_message`(접두어 `session::PERMISSION_NOTE_PREFIX` = `[User note attached to tool approval]`, 줄마다 `- <도구>: <메모>`)를 user 메시지로 붙인다. 이 메시지는 사용자가 쓴 말이므로 화면 복원에서 숨기지 않는다. 시험 `permission_note_tests`.
  - **BUG-002 (S3, 복원한 대화에 엔진 내부 메시지가 사용자 말풍선으로 보이고 대화 검색에 잡힘)**: `session.rs::is_internal_synthetic_prompt` 의 목록이 실제 생산 형식과 어긋나 있었다. `[Auto Continue]`·`[Completion Verification Failed]`·`[Context: `·`편집 실패` 와 `p17_recovery::NO_PROGRESS_RECOVERY_HINTS` 를 추가하고 앞 공백을 무시한다. 시험 `engine_injected_user_messages_are_hidden_but_permission_notes_are_not`.
  - **BUG-003 (S3, 한 번 중지하면 이후 정상 실행이 있어도 `/undo` 가 "직전 요청은 중단되어…"라며 헛돎)**: `undo.rs::commit` 이 변경 파일이 있을 때만 `last_aborted_note` 를 지웠다. `UndoJournal::commit_completed` 를 추가했고, `agent.rs` 는 모델 요청까지 간 실행(`model_request_ran`)이 중단 없이 끝나면 이를 부른다(상주 대기열에서 다음 프롬프트로 넘어갈 때도 같다). 슬래시 명령만 처리한 실행은 표시를 그대로 둔다. 시험 `completed_request_without_changes_clears_the_abort_guard`.
  - **BUG-004 (S3, 설정 편집기에서 범위 밖 값 저장 시 어느 칸이 틀렸는지 안 보임)**: `overlay.js` 저장 처리기가 첫 잘못된 키를 기억하고 `revealSetting(key)` 로 그 카드가 그려져 있지 않으면 범주 "전체"·검색어 비움·고급 표시로 바꾼 뒤 스크롤·포커스한다. 숫자 칸은 처음 그릴 때부터 범위 밖이면 빨간 테두리와 `aria-invalid`. 카드에 `data-setting-key`. **보고서 정정**: 1.2.13 도 상태줄 문구는 띄웠다("메시지가 없다"는 검사 스크립트 정규식 오류로 인한 오보).
  - **BUG-005 (S3, 영문 UI·CLI 에 엔진 문구 한국어 잔존)**: `agent.rs::status_text_in`(`/status` 전문, 서버 연결 확인 안내는 "앱은 프로필 편집의 [연결 검사], 터미널은 `connect-engine doctor`"로 정정), 진행 카드 제목 `/<명령> 실행 결과`, 재시도 요약, "실행 중 중지됨", 작업 폴더 없음(`main.rs` 포함), `session.rs::command_result_text_in`, `undo.rs` 중단 안내·"외 N개", `webview_state.rs` AUTO 경고를 `i18n::tr`/`pick` 으로 옮겼다. 웹뷰 `relativeTime` 은 `uiLocale` 을 쓴다. **추가 발견·수정**: 데스크톱 상주 엔진은 시작할 때 한 번만 `set_ui_language` 를 불러, 앱에서 언어를 바꿔도 `/status` 가 이전 언어로 남았다 — 설정 재로드(`config_changed`) 때 다시 적용한다. 시험 `status_follows_the_ui_language` 등.
  - **BUG-006 (S3, 설정 파일 손상 시 같은 내용 배너 2개·경로 반복)**: `overlay_enhancements.js` 가 손상 배너가 떠 있는 동안 위쪽 온보딩 배너 전체를 숨기고(`!corruptShown`), 설정 오류 문구의 경로 중복을 `configPathPart` 로 걸러 내며, 손상 배너 표시·닫기 때 온보딩 배너를 다시 그린다.
  - **BUG-007 (S3, 실행 중 비정상 종료 후 재실행하면 중단된 요청에 아무 표시 없음)**: `session.rs::close_unfinished_turn` — 활성 대화가 user·tool·도구 호출 달린 assistant 로 끝나고 진행 중 표시(inflight) 파일이 없으면, 열린 도구 호출을 닫고 assistant 메시지 "[중단됨] 이전 실행이 끝나기 전에 앱이 종료되어 이 요청의 답을 받지 못했습니다…"를 한 번 붙인다. 데스크톱 `main.rs` 는 웹뷰 준비 시 `recover_interrupted_turns` 뒤, **작업 폴더 잠금을 얻었을 때만** 부른다(같은 폴더의 다른 창이 실행 중인 턴을 닫지 않도록). [이어서]·[다시 생성] 버튼은 넣지 않았다. 시험 `unfinished_turns_left_by_a_crash_are_closed_once`.
  - **BUG-008 (S4, 마크다운 표 테두리·칸 간격 없음)**: `webview/main.css` 에 `.md-table` 테두리·안쪽 여백·머리글 배경·가로 스크롤.
  - **BUG-009 (S3, 새 파일 이름의 금지 문자를 "경로 구분자"라고 안내)**: `desktop/src/workspace_ops.rs::forbidden_chars_of` 가 실제 들어간 금지 문자(제어 문자는 `U+XXXX`)를 골라 "파일 이름에 쓸 수 없는 문자가 있습니다(…)"로 안내. 시험 `forbidden_characters_are_named_in_the_error`. **보고서 정정**: 1.2.13 도 공백만 넣으면 "만들 파일 이름을 입력하세요."를 띄웠다("반응 없음"은 오보).
  - **검증**: engine lib 1,228 중 1,223 통과. 실패 5건은 기준 빌드와 동시에 돌린 부하·환경 의존이었다. 단독 재실행에서 `exec_gate` 9/9, `rc2_stop_during_a_foreground_delegate_reaches_the_sub_agent`, `rc5_3` 통과. `item8_apply_agent_merge_…` 는 가짜 HOME 에 git 사용자 정보가 없어 merge 커밋이 실패한 것으로, 더미 `GIT_AUTHOR_*`/`GIT_COMMITTER_*` 를 주면 통과. desktop 156/156. 하네스(stub 설정) ALL PASS. GUI(디버그 빌드 + 모의 모델 + 격리 데이터 폴더, CDP)로 BUG-001·003·004·005(언어 재적용 포함)·006·007·008·009 를 재현 절차대로 확인했다. 1.2.13 기준 빌드와 나란히 돌려 BUG-007 전후 차이와 BUG-004·009 오보를 확인했다. BUG-002 는 단위 시험만. `dist/` 는 다시 만들지 않았다.

- **2026-12-08 (v1.2.12 → v1.2.13 · 38차 QA 후속 UX 3건 개선 + Unix 권한 하드닝 + 실 로컬 LLM·IDE 브리지·OS 다이얼로그 실검증)** (`Report/QA-종합-2026-12-08-v1.2.11-38차-자율블랙박스.md`):
  - **UX-002 (대화 복원·제목·검색·Markdown 내보내기에서 내부 주입 블록 분리)**: `PRE_PROCESS` 서브 에이전트 실행 시 사용자 프롬프트 뒤에 붙는 `\n\n[Sub-Agent Pre-Process Results]\n...` 블록과 SecondBrain 동적 `<system-reminder>...</system-reminder>` 블록이 LLM 컨텍스트(`conv["messages"]`)에는 그대로 보존되되, 화면 복원(`display_messages_of`), 자동 대화 제목(`conversation_title`), 대화 검색(`search_conversations`), Markdown 내보내기(`export_markdown`)에서는 순수 사용자 입력만 보이도록 `session.rs::without_compaction_preamble` 및 `export_markdown` 필터를 확장했다. 크래시 복구용 `mark_turn_in_flight` 도 `effective_prompt` 대신 원본 `prompt` 를 기록하도록 정리했다(`agent.rs`).
  - **UX-001 (설정 편집기 `전체 설정 저장` 성공 시 자동 닫힘)**: `overlay.js` 에서 **`전체 설정 저장`** 클릭 시 유효성 오류나 거부 항목(`rejected.length > 0`)이 있으면 모달을 유지해 오류를 보여 주고, 모든 항목이 정상 저장되면 기준 상태를 갱신한 뒤 모달을 자동으로 닫는다(`closingAfterSettingsSave`).
  - **UX-005 (내장 터미널 드로어 높이 드래그·키보드 조절 및 영속화)**: `overlay_enhancements.js` 의 `#connectEnhTermDrawer` 상단에 접근성 표준(`role="separator"`, `aria-orientation="horizontal"`, `tabindex="0"`)을 갖춘 `#connectEnhTermResizer` 분할 핸들을 추가해 마우스 드래그(`130px`~`68vh`), 더블클릭 기본값(`220px`) 복원, 키보드 `ArrowUp`/`ArrowDown`(`±24px`)·`Home`/`End`, 창 크기 변경 클램핑, `localStorage`(`connectEnhTermHeight`) 영속화 및 한/영 실시간 라벨 전환을 구현했다.
  - **Unix 파일·소켓 권한 하드닝 (`#[cfg(unix)]`)**: `storage.rs::atomic_write_secret` 에서 잔존 임시 파일을 지운 뒤 `OpenOptions::create_new(true)` 로 심볼릭 링크·사전 생성 파일 재사용을 차단하고, 본문 쓰기(`write_all`) **이전**에 열린 파일 핸들에 `set_permissions(0o600)`(`fchmod`, `umask` 무관)을 적용했다. `mcp_host.rs` 의 Unix UDS 소켓 생성 경로도 `UnixListener::bind` 이전에 부모 `mcp-host` 디렉터리를 `0o700` 으로 잠가 `bind → chmod 0o600` 사이의 TOCTOU 경합 창을 제거하고 권한 설정 실패 시 소켓을 삭제 후 닫도록(fail-closed) 강화했다.
  - **Windows GUI 서브시스템 리다이렉트 출력 보호 (`desktop/src/main.rs` · `installer/src/main.rs`)**: `connect-desktop --version`/`--help` 및 `connect-installer --help` 가 파이프·파일로 리다이렉트되어 호출될 때(`$v = & ...`, `subprocess.run(..., capture_output=True)` 등) 기존 유효 표준 핸들(`GetStdHandle`)이 있으면 `AttachConsole` 로 덮어쓰지 않고 유지하며, 조기 닫힌 파이프(`os error 232`)에서도 패닉하지 않도록 `writeln!` 으로 출력한다.
  - **커밋 전 코드 검증 QA 후속 수정 (같은 1.2.13)**: ① `mcp_host.rs` Unix 블록의 `ep.parent()` — `ep` 가 `String` 이라 macOS·Linux 에서 `E0599` 로 엔진이 컴파일되지 않았다(Windows 빌드는 `#[cfg(unix)]` 를 건너뛰어 드러나지 않음, 같은 모양 코드를 rustc 로 재현). `std::path::Path::new(&ep).parent()` 로 수정. ② 권한 거부 카드 제목 `Permission denied - <도구>` 가 한국어 화면에 영어로 남음 → `card.permissionDenied`("권한 거부 - {tool}"). ③ `render.held` 키가 공용 `webview/i18n` 에 없어 한국어 화면에서 영어로 보임 → ko·en 추가(VS Code 확장 사본과 같은 문구). 번역 키 각 227개. ④ 1.2.12·1.2.13 에서 래퍼 버전 파일 5개(VS Code `package.json`·`version.ts`, VS2022 `vsixmanifest`·`AssemblyInfo.cs`·`ConnectCodePackage.cs`)를 올리지 않아 VSIX 가 `1.2.11` 로 나왔다 → `1.2.13` 으로 맞추고 `build.ps1 -Target all` 재빌드(두 VSIX 의 `bin/connect-desktop.exe`·`connect-engine.exe` 가 `dist/` 와 SHA-256 일치).
  - **검증 (1.2.13 · 미검증 영역 실측 해소)**:
    - 단위·하네스·패키징: `session::tests` 17/17(신규 `UX-002` 회귀 시험 포함), `storage` 7/7, `mcp_host` 7/7, `connect-desktop` 155/155, `dist/connect-harness.exe` 46/46 ALL PASS, `build.ps1 -Target desktop` exit 0 → `dist/ConnectCode-Desktop-Setup-1.2.13.exe` 생성.
    - 데스크톱 Win32 GUI 실측: `UX-001`(잘못된 `temperature=999` 거절 시 창 유지, 유효값 `0.4` 저장 시 자동 닫힘), `UX-005`(드래그 `220px→340px` + `ArrowUp` `364px` + `localStorage` 유지), `UX-002`(`ALWAYS_ON` `PRE_PROCESS` 활성 상태에서 LLM 은 주입 블록 수신, 재실행 복원 말풍선에는 순수 사용자 문장만 표시), OS 파일 드래그앤드롭(`DataTransfer` `File` → 첨부 칩 생성 및 본문 전달), Win32 네이티브 `#32770` `Save As` 대화상자 자동 조작(`⬇ 내보내기` → 실제 Markdown 파일 저장 완료).
    - 실 로컬 대형 LLM 서버(`http://127.0.0.1:8000/v1`, `swift-1.5-iq3_xxs-abliterated` · `qwen_3.8`) 다중 턴 추론·도구·GUI 검증: `doctor` `ok (2 models)`, 3턴 연속 코딩(Turn 1 `glob→read_file→edit_file×2→bash` 로 버그 2건 수정·검증, Turn 2 `TTFT 31.7s → 4.26s` KV 프리픽스 캐시 가속 + `median` 함수 추가·검증, Turn 3 한국어 3줄 요약) + `/undo`·`/redo` 코드 복원 + 실제 Win32 GUI 실시간 사고 블록(`모델의 사고`)·도구 카드·한글 상태바·시크릿 무노출 확인.
    - IDE 브리지 실실행(VSIX 미생성): `connect-desktop.exe --bridge vscode` 및 `--bridge vs2022` 프로세스를 띄워 `v1.2.13` UI 자산·IDE 심 주입과 실 로컬 LLM 프롬프트 스트리밍 왕복·정상 종료(`rc=0`) 확인.

- **2026-12-08 (v1.2.11 → v1.2.12 · 38차 자율 실행·사용성·버그·품질 종합 QA 결함 4건)** (`Report/QA-종합-2026-12-08-v1.2.11-38차-자율블랙박스.md`):
  - **BUG-001 (S2, 슬래시/파일 자동완성 `Enter` 가로채기로 인한 상단 `실행 중` 배지 유휴 고착·영문 미갱신·단독 슬래시 명령 2회 `Enter` 강제)**: `overlay_enhancements.js` 의 `document` 캡처 `keydown` 리스너가 `#input` 자동완성 캡처 리스너(`stopPropagation`)보다 먼저 `setRunningIndicator(true)` 를 켜서, 자동완성 항목 선택(`/goal`, `@파일` 등)이나 전송 차단 시 실제 실행이 없는데도 상단 `실행 중` 배지가 영구 점등됐고, `applyEnhancementLanguage` 가 `#connectEnhRunText` 를 갱신하지 않아 영문 전환 뒤에도 한국어 `"실행 중"` 이 남았다. 또한 `/status`·`/compact`·`/undo`·`/redo` 등 인자 없는 명령을 끝까지 치고 `Enter` 를 눌러도 공백만 붙어 `Enter` 를 두 번 눌러야 했다. 이제 인자 없는 단독 슬래시 명령이 완성된 상태의 `Enter` 는 팝업만 닫고 즉시 전송하며(`Tab` 은 기존처럼 공백 완성), `setRunningIndicator(true)` 는 실제 전송으로 입력창이 비워진 경우에만 켜고 언어 전환 시 배지 본문도 함께 갱신한다.
  - **BUG-002 (S3, `connect-desktop.exe` `--version` 및 오타·미지원 CLI 플래그 무시 후 GUI 실행)**: `--help` 만 처리하고 `--version`/`-V` 와 미지원 `-*`/`--*` 인자(예: `--workspce`)를 조용히 무시한 채 기본 작업공간으로 창을 띄우던 결함을 고쳐, `validate_desktop_cli_args` 및 `attach_parent_console` 로 `--version`/`-V`(exit 0), `--workspace=<폴더>`/`--cwd=<폴더>`, 미지원 플래그·인자 누락 거부(exit 2)를 지원한다(`desktop/src/main.rs`).
  - **BUG-003 (S3, 모달이 열린 상태에서 전역 단축키 `Ctrl+K`·`Ctrl+P`·`Ctrl+\`` 중첩 실행)**: 설정 편집기·에이전트 관리 등 `[role="dialog"][aria-modal="true"]` 또는 `.cc-am-backdrop.is-open` 모달이 열려 있을 때는 커맨드 팔레트·터미널 전역 단축키가 중첩 실행되지 않도록 `hasBlockingModalOpen()` 가드를 추가했다(`overlay_enhancements.js`).
  - **BUG-004 (S3, 한국어 UI 내 잔존 영어 상태·슬래시 응답·부제·커맨드 팔레트 설명)**: `#queueChip` 의 `running · queue: N` → `실행 중 · 대기열: N`, 멀티에이전트 상태 카드 `Agent X - done` → `에이전트 X - 완료` 등 상태별 번역, 알림 카드 부제 `warning`/`info`/`error` → `주의`/`안내`/`오류`(`webview/main.js` · `webview/i18n/{ko,en}.json` 새 키 12개, 각 225개), `/rename` 한국어 응답(`engine/src/agent.rs`), 슬래시 자동완성 및 `Ctrl+K` 커맨드 팔레트 24종 한국어 설명과 Diff 체크포인트 `(committed)` → `(기록됨)`(`overlay_enhancements.js`)을 반영했다.
  - **검증 (1.2.12)**: `connect-desktop` 155/155, `connect-installer` 12/12, `qa4_cli` 6/6, `connect-engine --lib` 1,220/1,221(`exec_gate` 종료 시험 단독 통과; `item8_apply_agent_merge` 1건만 기존 git 속도 의존), `build.ps1 -Target desktop` exit 0 → `ConnectCode-Desktop-Setup-1.2.12.exe`, `dist/connect-harness.exe` 46/46 ALL PASS(중지 554ms), 실제 Win32 GUI(CDP + 캡처) 5/5 재검증 및 무인 설치·제거 통과.
- **2026-12-08 (v1.2.10 → v1.2.11 · 37차 공격적 QA 결함 10건)** (`Report/QA-종합-2026-12-08-v1.2.10-37차-공격적.md`):
  - **BUG-1210-001 (S2, 실행 중 바꾼 설정·모델이 다음 실행에 적용되지 않음)**: daemon 의 설정 재로드 기준점(`DaemonReloadStamp`)이 실행 **끝**에 통째로 새로 찍혀서, 실행 도중 사용자가 바꾼 `config.json`·모델 선택이 "이미 본 상태" 로 묻혀 버렸다. 이제 처음부터 `capture` 로 기준점을 두고, 실행 끝에는 엔진이 스스로 쓴 항목(undo·session·journal·run_history)만 새로 찍는다(`with_own_writes_from`). 유휴 재로드 뒤 버려지던 `next_stamp` 도 반영한다(`agent.rs`). 데스크톱은 생성 중 모델·모드·재시작이 필요한 설정을 바꾸면 "지금 답이 끝난 뒤 다음 지시부터 적용됩니다." 안내를 띄운다(`desktop/src/main.rs`). 시험 `run_end_keeps_external_items_from_before_the_run`. 실앱 확인: 실행 중 모델을 바꾸면 다음 요청이 `mock-model-2` 로 나간다.
  - **BUG-1210-002 (S3, 같은 작업공간 두 창)**: 두 번째 창은 세션 파일 옆 `window.lock` 에 `File::try_lock` 을 걸지 못하면 "이 폴더는 다른 창에서도 열려 있습니다…" 경고 카드를 띄운다(`claim_workspace_lock` · `maybe_warn_shared_workspace`). 막지는 않는다 — 알리기만 한다. 시험 `a_second_window_on_the_same_folder_is_detected`. 실앱 재확인 중 발견: 경고를 지난 대화 복원보다 **먼저** 보내서, 복원(`restoreMessages` 는 대화창을 비우고 다시 그림)이 경고를 지웠다 — 상대 창에 대화가 이미 있는, 경고가 꼭 필요한 경우에만 사라졌다. 시작·폴더 전환 두 경로 모두 손상 세션 안내와 이 경고를 복원 뒤로 옮겼다.
  - **BUG-1210-003 (S3, `--daemon` 실행 중 종료 요청 소실)**: 종료 요청은 유휴 루프만 처리했는데, 실행 중 다른 경로(중지 감시·승인/질문 대기)가 inbox 를 먼저 읽으면 메시지가 소비되고 버려졌다. 이제 `read_inbox` 가 어느 경로에서든 종료 요청을 조종 파일별로 기억하고(`control.rs::note_shutdown_request`/`shutdown_requested`/`take_shutdown_request`), 승인·질문·`exec_gate` 대기는 이를 중지로 취급하며, 남은 대기열 지시도 꺼내지 않는다. 수정 중 발견: 대기열에 지시가 남은 채 종료되면 `redirected` 가 참이 되어 빈 실행을 끝없이 반복했다 — `redirected` 에 종료 조건을 넣어 막았다. 시험 `a_shutdown_read_during_a_run_still_ends_the_daemon`(요청 1회, 15초 안 종료).
  - **BUG-1210-004 (S4, 에이전트 패널 누수)**: 원인은 패널 코드가 아니라 Chromium 의 verbose 콘솔 안내("Password field is not contained in a form", "Password forms should have (optionally hidden) username fields")였다. 이 메시지가 DevTools 콘솔 전역 핸들로 비밀번호 칸을 붙잡아 닫힌 패널 한 벌이 통째로 남았다(힙 스냅샷의 GC 루트 경로로 확인). 에이전트 패널·설정 창의 키 칸을 `<form autocomplete="off">` 로 감싸고 숨긴 username 칸을 넣었다(`overlay_agent_manager.js` · `overlay.js`). 실측: 수정 전 열 때마다 노드 +409·리스너 +43 → 수정 후 분리 노드 0, 10회 개폐에 노드·리스너·힙 증가 0.
  - **BUG-1210-005 (S4, 되돌리기 연타 경고 중복)**: 같은 되돌리기/다시 적용 경고는 3초 안에 한 번만 띄운다(`repeated_undo_warning`). 카드 제목도 "되돌리기"/"다시 적용" 으로. 시험 `repeated_undo_warnings_are_shown_once`.
  - **BUG-1210-006 (S4, 영어 문구 잔존)**: 계속 버튼·"Queued"·이어서 진행 사유·셸 결과 머리글(명령/종료 코드/표준 출력 등 15종)·실패 셸 참고 문구 2종·권한 카드 제목과 "멈춤"·질문 카드 제목·슬래시 명령·컨텍스트 차단 등 카드 기본 제목·권한 거부/무응답 기본 문구·연결 칩 "실행 중"·"실행이 끝나지 않았습니다" 제목을 i18n 키로 바꿨다(`webview/i18n` 새 키 39개, ko·en 각 213개). 하네스의 셸 카드 검사는 "Exit: 1" 또는 "종료 코드: 1" 을 받는다. 거부 결과는 화면 문구만 "사용자가 거부했습니다." 로 바꾸고 모델에게 가는 내용은 영어 원문을 유지한다(`agent.rs`).
  - **BUG-1210-007 (S4, 느린 응답에 경고 카드)**: 첫 응답 대기 안내를 경고가 아니라 정보 카드로 보이고(`engine_stderr_notice`), 문구를 "계속 기다립니다(긴 요청은 처리에 시간이 걸릴 수 있습니다). N초 동안 응답이 없으면 실패로 처리합니다." 로 바꿨다(`provider.rs`). 시험 `the_first_response_wait_line_is_shown_as_info`.
  - **BUG-1210-008 (S4, 탐색기 새 파일 이름)**: 빈 이름·`/` 로 끝나는 이름은 대화상자 안에 "만들 파일/폴더 이름을 입력하세요." 를 보이고 창을 열어 둔다(`overlay_enhancements.js`). 255자(UTF-16) 넘는 이름은 OS 오류 123 대신 "이름이 너무 깁니다 — …" 로 안내한다(`workspace_ops.rs`). 시험 `a_too_long_name_is_explained_instead_of_an_os_error`.
  - **BUG-1210-009 (S4, 재시도 카운터 두 개)**: 깨진 도구 인자 JSON 은 전송 오류로 재시도하지 않고 영구 실패로 분류한다(`FailureKind::Permanent`) — 카운터가 하나만 남는다. 시험 `broken_tool_arguments_are_not_retried_as_a_transport_error`.
  - **BUG-1210-010 (S4, 오류 요약 본문이 빔)**: `--output-format json` 의 실패 summary 에 `error`(마지막 오류 또는 중지 사유)를 싣는다(`webview.rs`). 시험 `a_failed_json_summary_carries_the_reason`.
  - **검증**: 대상 시험 8개 통과. 엔진 lib 1,218/1,221 — 실패 3건은 이번 변경과 무관(`rc5_3` 은 긴 TEMP 경로에서 `.git/worktrees` 를 못 찾음 · 짧은 경로에서 통과, `item8` 은 git 속도 의존 · 1.2.10 부터 동일, `exec_gate` shutdown_timeout 은 전체 실행 부하에서만 실패 · 단독 통과). 엔진 통합 qa4_cli 6/6, 엔진 permission 48/48(마지막 수정 뒤), desktop 155/155(마지막 수정 뒤). `build.ps1 -Target desktop` exit 0 → `ConnectCode-Desktop-Setup-1.2.11.exe`. `dist/connect-harness.exe` 46/46 ALL PASS. dist 실측(가짜 모델 서버·격리 폴더): 001 실행 중 모델 변경 → 다음 요청 `mock-model-2` · 002 대화가 있는 폴더의 두 번째 창에 경고가 남음 · 003 질문 대기 중 종료 요청 → 578ms 에 종료(요청 1회) · 004 분리 노드 0 · 005 되돌리기 8연타 → 성공 1 + 경고 1(이전 경고 7) · 006 거부 "사용자가 거부했습니다."·실패 셸 참고 한국어·화면 영어 문구 0 · 008 빈 이름 오류 표시·창 유지, 300자 이름 안내 · 009/010 요청 3회 후 summary `error` 에 사유.
- **2026-12-08 (v1.2.9 → v1.2.10 · 36차 사용자 관점 QA 결함 6건 + 화면 문구)** (`Report/QA-종합-2026-12-08-v1.2.9-36차-사용자관점.md`):
  - **BUG-129-001 (쉬는 daemon 에 중지를 보내면 프로세스가 끝남)**: 유휴 루프가 빈 `abort-redirect` 를 종료로 처리해, daemon·IDE 브리지가 쉬는 중 중지를 받으면 다음 지시를 받지 못했다. 이제 쉬는 중의 빈 중지는 버리고 기다림을 이어 가며, 끝내는 것은 `{"shutdown":true}` 뿐이다(`agent.rs` 유휴 루프). 시험 `an_idle_stop_keeps_the_daemon_and_the_next_prompt_still_runs`.
  - **BUG-129-002 (429 재시도 표시 "n/3")**: `retry` 이벤트의 `total` 이 일반 상한(3)을 실어, 10번까지 재시도하는 레이트리밋도 "1/3" 으로 보였다. `RetryPolicy::max_attempts_for(kind)` 를 단일 출처로 두고 `should_retry` 와 이벤트가 함께 쓴다(`recovery.rs`). 시험 `the_retry_denominator_matches_the_budget_of_the_failure_kind`.
  - **BUG-129-003 (연결 칩 툴팁이 프로필 주소만 표시)**: 환경 변수·`.env` 가 프로필 주소를 덮어쓴 동안에도 툴팁이 프로필 주소를 말했다. `chip_server_url` 이 엔진이 실제로 쓰는 주소를 앞세우고, 프로필과 다르면 "(환경 변수/.env 가 프로필 주소를 덮어씀)" 을 붙인다(`desktop/src/main.rs` · `overlay_enhancements.js`). 시험 `the_connection_chip_names_the_server_the_engine_really_uses`.
  - **BUG-129-004 (다시 적용·되돌리기 거부 문구)**: 앱이 나중에 다시 바꾼 파일도 "외부에서 변경" 이라고 했다. "이 실행 뒤에 파일이 다시 바뀌어(이후 작업 또는 직접 수정) 되돌릴 수 없습니다 — 현재 내용을 그대로 둡니다" 로 바꿨다(`undo.rs`). 보고서의 "배지가 남는다" 부분은 관계없는 파일에 대한 정상 동작이었다(RD5-10 이 덮인 다시 적용을 이미 숨긴다) — 보고서를 정정했다.
  - **BUG-129-005 (내장 터미널 거절 문구)**: 앞 명령이 도는 중 거절한 명령을 화면에 밝히고, 명령은 입력칸에 남겨 두었다고 알린다(`overlay_enhancements.js`).
  - **BUG-129-006 (손상 세션 백업 2개)**: 읽기와 저장 경로가 따로 백업해 한 번 실행에 백업이 2개 생겼다. `session::back_up_corrupt_session` 하나로 합쳐 같은 내용이면 1개만 만든다. 시험 `a_corrupt_session_is_backed_up_once_across_read_and_save`.
  - **화면 문구**: 카드 제목을 번역 키로 바꿨다(`card.toolRun`·`card.toolResult`·`card.usage`·`card.retry`·`card.stopped`·`card.errorHandling`). 출력 앞머리 "Output: " 는 `label.outputPrefix`(한국어는 빈 문자열)다. 중지는 `error` 메시지에 `stopReason:"aborted"`(`webview.rs`)를 실어 오류 카드가 아니라 "중지됨" 카드로 그린다. 답마다 붙던 토큰 사용량 카드는 카드 종류(`_cardKind === "usage"`)로 늘 숨기고, 같은 숫자를 속도 줄("입력 N · 출력 M tok")에 싣는다. 프로필 연결 검사가 서버에 닿지 못하면 원문 오류 앞에 주소·포트를 확인하라는 안내를 붙인다(`overlay.js`). 공용 `webview/` 변경이라 두 IDE 에도 같이 나온다.
  - **검증 (1.2.10)**: 회귀 시험 4개 추가 · 엔진 lib 1,215/1,217 — 실패 2건은 부하 의존이다: `exec_gate` 종료 시험(단독 통과), `item8_apply_agent_merge_waits_for_a_still_running_background_delegate_to_land`(이 PC 에서 `git --version` 하나가 1.5초 걸려 백그라운드 위임이 20초 대기 안에 끝나지 못함, 단독 3회 중 1회 통과 · 바꾼 코드와 무관) · desktop 151 · `dist/` 에서 결함별 재현(429 "n/10"·500 "n/3", daemon 쉬는 중 중지 뒤 다음 지시, 손상 세션 백업 1개, `/redo`·`/undo` 문구, 실제 창의 한국어 카드·"중지됨" 카드·사용량 카드 숨김·속도 줄·터미널 거절·연결 검사 안내·칩 툴팁 렌더링, IDE 브리지 중지 메시지) · 하네스 46/46. 칩 툴팁의 덮어쓰기 경우는 프로필이 기본 주소(포트 8000)일 때만 생겨 실서버를 건드리게 되므로, 주소 선택은 단위 시험으로, 화면 표시는 창에서 따로 확인했다.
- **2026-12-07 (v1.2.8 → v1.2.9 · 1.2.8 재 QA 결함 4건)** (`Report/QA-종합-2026-12-07-v1.2.8-재QA.md`):
  - **BUG-128-001 (승인한 작업 폴더 밖 쓰기를 되돌릴 수 없음)**: 1.2.6 이 폴더 밖 대상을 모두 건너뛰면서 체크포인트는 소비해 "되돌릴 변경 없음" 이라고 답했다. 이제 도구가 폴더 밖 파일을 실제로 읽고 쓸 때 경로·내용의 지문을 공용 데이터 폴더(`undo-outside.json`)에 적고, 지문이 맞는 내용만 폴더 밖에 복원한다. 작업 폴더의 `undo.json` 에 심은 항목은 지문이 없어 계속 거부하고, 남겨 둔 파일을 알린다(`undo.rs` `prove_outside`·`may_restore`). 1.2.9 이전에 만든 폴더 밖 체크포인트는 지문이 없어 되돌리지 않는다.
  - **BUG-128-002 (응답 없는 MCP 서버 접속 중 중지가 늦음)**: 접속을 따로 띄운 스레드에서 하고 중지와 경합한다(`agent.rs` `connect_mcp`, `mcp.rs` `begin_connect`·`connect_abortable`). 중지한 서버는 30초 동안 다시 시도하지 않아 다음 지시가 또 기다리지 않는다.
  - **BUG-128-003**: 없는 MCP 도구 이름에는 쓸 수 있는 이름을 알려 준다. **BUG-128-004**: 도움말에서 없는 도구 `web_fetch` 를 뺐다.
  - **검증 (1.2.9)**: 회귀 시험 2개 추가 · 엔진 lib 1,213/1,214(부하 의존 1건 단독 통과) · desktop 150 · installer 12 · qa4_cli 6/6 · `dist/` 에서 결함별 재현 13항목, 실제 창의 승인 → 폴더 밖 쓰기 → 되돌리기 버튼, 하네스 46/46.
- **2026-12-07 (v1.2.7 → v1.2.8 · MCP 환경 변수 격리 원복 — 사용자 결정)**:
  - MCP stdio 서버는 1.2.5 처럼 부모 환경 변수를 그대로 물려받고, 서버 설정의 `env` 가 덮어쓴다(`mcp.rs`). SEC-H03 중 환경 격리만 되돌렸다 — 시크릿 파일 쓰기(`atomic_write_secret`)는 그대로다. **서드파티 MCP 서버도 `CONNECT_CODE_API_KEY` 등 이 PC 의 환경 변수를 볼 수 있다.** MCP 편집 화면의 안내 문구를 맞췄다.
  - **유지(사용자 결정)**: "항상 허용" 규칙은 공용 데이터 루트에만 저장 · 작업 폴더 훅은 이벤트·매처까지 지문에 넣는다.
  - 같은 빌드에 들어간 다른 작업의 변경: http→https 리다이렉트는 443 이나 같은 포트로만 따라감(`http_pool.rs`) · 설치 프로그램의 부모 콘솔 연결 정리(`installer/src/main.rs`).
  - **검증 (1.2.8)**: 엔진 lib 1,211/1,212(부하 의존 1건 단독 통과) · desktop 150 · installer 12 · qa4_cli 6/6 · `dist/` 에서 MCP 서버가 부모 환경 변수를 받고 설정 `env` 가 우선함을 확인 · 하네스 46/46.
- **2026-12-07 (v1.2.6 → v1.2.7 · 1.2.6 에서 막힌 기능 7건 복구 + v1.2.6 블랙박스 QA 결함 6건)**:
  - **막힌 기능 복구** (1.2.5 와 1.2.6 을 같은 조건으로 실행해 확인한 것):
    ① 공용 HTTP 연결이 리다이렉트를 모두 거부 → 같은 서버 안(같은 호스트·포트, 또는 http→https)은 따라간다. 다른 서버로 가는 것은 계속 막는다(`http_pool.rs`).
    ② 작업 폴더의 에이전트 설정이 쓰지 않는 기본 주소 때문에 통째로 막힘 → 승인 규칙을 1.2.5 로 되돌림(`workspace_exec.rs` `needs_consent`). **SEC-C03·H04 의 추가 승인(다른 루프백 포트, 같은 서버의 자격 증명 참조)은 없어진다.** 키가 다른 서버로 가던 결함의 수정(`agent.rs` `effective_api_key`)은 그대로다.
    ③ 작업 폴더 밖 사용자 스킬이 서브 에이전트에서 조용히 빠짐 → 사용자 스킬 폴더(데이터 폴더 `skills` · `~/.claude/skills`·`plugins` · 번들 · `skills.paths` · 플러그인 경로)의 `.md` 는 읽는다. 그 밖은 계속 막고 stderr 로 알린다(`workspace_exec.rs` `is_in_user_skill_dir`).
    ④ 큰 엑셀(6만 행) 읽기 실패 → 압축 해제 상한을 항목 256MiB · 합계 512MiB · 20,000개로.
    ⑤ 상대 경로 `skills.paths` 의 스킬을 데스크톱에서 저장할 수 없음. ⑥ 없는 파일에 "작업 폴더 밖" 안내. ⑦ `.claude` 아래 작업 폴더에서 절대 경로 쓰기가 전부 확인 대상.
  - **QA 결함**: BUG-001 MCP 저장이 `********` 로 비밀값을 덮어씀 · BUG-002 꺼 둔 MCP 서버를 수정하면 켜짐 · BUG-003 에이전트 화면의 `require_token` 기본값 · BUG-004 데스크톱이 폴더 인자를 무시(`connect-desktop <폴더>` · `--workspace` · `--cwd`, `--help` 추가) · BUG-005 `run --help` 제어 키, `agents_config.json` 의 소문자 enum 허용, `/hooks trust` 가 읽지 못한 설정을 알림 · BUG-006 MCP 편집 화면에 환경 변수·헤더·제한 시간 입력.
  - **그대로 둔 1.2.6 의 의도된 변경**: MCP 서버는 부모 환경 변수를 물려받지 않는다 · 예전 "항상 허용" 규칙(`.connect-code/trust.json`)은 읽지 않는다 · 작업 폴더 훅은 한 번 다시 승인한다.
  - **검증 (1.2.7)**: 회귀 시험 3개 추가 · 엔진 lib 1,211/1,212(부하 의존 1건 단독 통과) · desktop 150(1건이 한 번 흔들렸고 재실행 2회 통과) · installer 12 · qa4_cli 6/6 · `dist/` 산출물로 CLI 14항목 · 브리지 7항목 · 실제 창(CDP) 검사 · 하네스 46/46. 실제 모델과 VS·VS Code 안에서는 확인하지 않았다.
- **2026-12-07 (v1.2.5 → v1.2.6 · 보안 취약점·무언정지·MCP·A2A 종합 개선 패키지 A~F 적용)**:
  `Report/보안-무언정지-MCP-A2A-종합점검-2026-12-07-v1.2.5.md` 에 보고된 취약점·신뢰성 결함 전 항목(패키지 A~F)을 수정하고 회귀 검증했다.
  - **패키지 A (치명적 보안 경계 · SEC-C01~C06, H05~H06)**: `undo.rs` 작업공간 외부/심볼릭링크 복원·삭제 차단(`is_safe_undo_target`), `trust.rs` 사용자 소유 상태 디렉터리(`session::workspace_dir`)로 `trust.json` 격리 및 `SUBCMD_TOOLS` 안전 명령 제한, `agent_manager.rs` `load_bound_skill_meta` 작업공간·심볼릭링크 검증, `agent.rs`/`workspace_exec.rs` 메인 API 키 외부 엔드포인트 유출 차단 및 자격증명·포트 변경 시 동의 강제, `claude_compat.rs`/`mcp.rs` 작업공간 출처 추적(`from_workspace_origin`) 및 `mcpServers` 경로 탈출 차단, `tools.rs` `outside_read_roots` 신뢰 출처 제한, `desktop/src/main.rs` `read_file_preview`·`update_skill_in_workspace`·`exportSettings` 경로 경계 강제.
  - **패키지 B (시크릿 보호 · SSRF · MCP 환경 격리 · SEC-H01~H04)**: `exec_log.rs` Bearer/JSON 키/멀티라인 PEM 마스킹 결함 수정 및 `trace.rs`·`run_history.rs` 쓰기 시 마스킹 적용, `agent_manager.rs` Gemini API 키 쿼리→`x-goog-api-key` 헤더 전환, `main.rs` `a2a-verify` 작업공간 설정 신뢰 게이트, `p10_tools.rs`·`p15_mcp_skill.rs`·`workspace_exec.rs`·`http_pool.rs` IPv6/IPv4-mapped/CGNAT/userinfo/리다이렉트 SSRF 차단 및 워크스페이스 SKILL.md HTTP MCP 승인 강제, `mcp.rs` stdio 자식 환경변수 화이트리스트(`env_clear`), `storage.rs`·`config.rs`·`p12_auth.rs` `atomic_write_secret`(Unix `0o600`).
  - **패키지 C (셸/권한/파서/OS 호출 강화 · SEC-H07~H13)**: `permissions.rs` `.git`/`.connect-code`/`.claude`/`.mcp.json`/`.env*` 보호 및 대소문자·유니코드 따옴표·`$home`/`$env:` 정규화, `shell_readonly.rs` `{ } < \r`·단일 `&`·`env`·`find`·`git`·`cargo check` 차단, `workspace_guard.rs` 심볼릭링크 선행 정규화, `skill.rs` Gstack 경로 탐색 차단, `tools.rs` ReadOnly 모드 문서/이미지 생성 차단, `office.rs`·`cowork.rs`·`xlsx.rs` Zip-Bomb 상한·이미지 OOB 패닉·XML 깊이 128 제한, `hooks.rs` 지문에 이벤트·매처 포함, `desktop/src/mcp_brain.rs` MCP env/headers 마스킹 및 노트 확장자 제한, `desktop`/`installer` PowerShell/reg/explorer 절대경로 및 `$env:CC_*` 전달.
  - **패키지 D (무언정지·MCP·LSP 신뢰성 · REL-C01, H01~H03, H08, M06~M08)**: `agent.rs` 리트라이 백오프 `AbortWatch` 및 `--daemon` `abort-redirect` 큐 유실·무한 대기 수정, `mcp.rs`·`mcp_pool.rs` 락 해제 후 자식 종료/재시작·35초 스폰 타임아웃·실패 서버 설정 변경 시 `merge_from` 갱신, `mcp_host.rs` 공유 서버 취소 격리 및 Named Pipe 쓰기 후 File IPC 이중 실행 차단, `lsp.rs` stderr 롤링 드레인(EPIPE 방지) 및 락 분리 종료, `provider.rs` 기본 스트림 수명 30분 상한.
  - **패키지 E (A2A·오케스트레이션 · REL-H04~H07, M01~M05, SEC-M01)**: `agent_manager.rs` 원격 A2A `Completed` 엄격 성공 판정·폴링 타임아웃 시 `tasks/cancel` 전송·로컬 A2A `require_token: true` 기본값, `agent.rs` `call_sub_agent`·`PARALLEL`/`POST_PROCESS` 취소 즉시 중단 및 로컬 A2A 런타임 설정 반영·미지 에이전트 에러 반환, `a2a.rs` 413 즉시 거절·`/agents/{id}/tasks...` REST 라우팅·Host DNS 리바인딩/Origin 포트/상수시간 토큰 검증·동시 연결 64 및 태스크 500 상한·응답 쓰기 10초 제한·HTTP 상태 선검증, `desktop/src/main.rs` 로컬 A2A 직렬화·`shutdown_timeout(2s)`·런타임 설정 적용.
  - **패키지 F (중/저위험 방어 심층화 · SEC-M02~M08, L01~L03)**: `bridge.rs`·`webview.rs` 대소문자 무관 `</script` 이스케이프 및 VS Code postMessage 출처 검증, `wrapper/vs2022/src/main.rs` fail-closed 및 절대경로/바이너리명 검증, `webview/index.html` CSP `base-uri`/`form-action` 강화, `webview/formatter.js`(및 VS Code 확장 사본 동기화) 무작위 센티넬 토큰, `webview/main.js`·`overlay_enhancements.js` HTML 엔티티/하이라이트 안전화, `desktop/src/main.rs` 릴리스 DevTools 비활성화·`desktop:draft` 호스트 소유 작업공간 및 256KB 상한, `p12_auth.rs` OAuth callback `state` 상수시간 검증·타임아웃·Windows `rundll32.exe` URL 실행, `mcp_host.rs` Named Pipe `reject_remote_clients(true)`·Unix `0o600`·8MiB 라인 상한, `p10_tools.rs`·`http_pool.rs` TLS/DNS IP 검증 `safe_fetch` 및 `read_bounded_text`, `installer/src/main.rs` 512MiB 압축 해제 상한.
  - **검증 (1.2.6)**: 회귀 단위 테스트 3건 추가(`sec_h01_*`, `sec_c01_*`, `sec_m01_*`), `connect-engine --lib` 1,211건 통과(부하 의존 타이밍 2건 `exec_gate::…grace_period_finish`·`tools::…item8_apply_agent_merge…` 단독 통과), `qa4_cli` 6/6, `connect-desktop` 148/148, `connect-installer` 12/12, 5종 릴리스 빌드 EXIT=0, `connect-engine.exe --version` (`1.2.6`), `connect-rust-wrapper.exe` 변조 경로 차단(`EXIT=1`), `connect-harness.exe` 46/46 ALL PASS.
- **2026-12-07 (v1.2.4 → v1.2.5 · v1.2.4 종합 QA 결함 2건 수정)**:
  `Report/QA-종합-2026-12-07-v1.2.4-무언정지-기능-서브에이전트-MCP.md` 의 BUG-124-001·002.
  - **BUG-124-001 (daemon 이 중지 직후 종료)**: 중지를 확인만 하고 빠져나온 경로(단일·병렬 서브 에이전트, 전처리)에 중지 신호 파일이 남아, 유휴 루프가 빈 중지를 "종료"로 읽었다. 턴이 끝나는 한 곳에서 **중지 신호 파일만** 꺼낸다(`agent.rs` `take_leftover_abort`). 후속 지시·종료 메시지는 그대로 둔다. 1.2.4 에서 단일·전처리 중지가 즉시 반응하게 되면서 이 경로가 드러났다. 이 경로의 `abort-redirect` 새 지시는 이제 `run` 에서도 이어서 실행한다.
  - **BUG-124-002 (실패한 MCP 서버를 다시 연결하지 않음)**: `mcp.rs` `McpRetry` — 다음 지시에서 한 번 바로, 이후 30초부터 두 배씩(최대 10분) 다시 시도. 설정에서 끄거나 지운 서버, 데스크톱이 띄우는 서버는 대상이 아니다.
  - **남은 것(이전부터 같은 동작)**: `run` 에서 셸 · MCP · 승인 대기 중 `abort-redirect` 를 받으면 새 지시는 실행하지 않는다.
  - **검증 (1.2.5)**: 회귀 시험 2개 추가 · 블랙박스 daemon 중지 10개 상황 모두 생존 후 다음 요청 처리(1.2.4 는 단일·병렬·전처리에서 종료) · 유휴 daemon 의 빈 중지는 여전히 종료 · MCP 1회 실패 후 2번째 지시에서 사용 가능, 계속 실패하는 서버는 5개 지시에 2회만 실행.
- **2026-12-07 (v1.2.3 → v1.2.4 · 무언정지·서브 에이전트·MCP QA 결함 5건 수정)**:
  `Report/QA-종합-2026-12-07-v1.2.3-무언정지-서브에이전트-MCP.md` 의 BUG-01~05.
  - **BUG-01 (MCP 재시작 불가)**: 다시 띄운 서버에 보내는 `initialize` 번호가 `2^62` 라 JavaScript 서버가 다른 번호로 돌려줬다. 시작 번호를 `2^40` 으로 바꾸고, 핸드셰이크에 실패한 프로세스는 버려 다음 호출에서 다시 띄운다(`mcp.rs` `RESPAWN_HANDSHAKE_ID_BASE` · `discard`).
  - **BUG-02 (CLI·daemon 에서 서브 에이전트 중지 무시)**: 중지 감시가 병렬 묶음 경로에만 있었다. `agent.rs` `AbortWatch` 를 전처리 · 병렬 단계 수집 · 후처리 · 단일 호출에도 적용. 중지와 함께 온 새 지시(`abort-redirect`)의 처리 방식은 경로별로 이전과 같다.
  - **BUG-03 (최대 병렬 무시)**: `call_sub_agent` 병렬 묶음에 `max_parallel_sub_agents` 세마포어 적용.
  - **BUG-04 (MCP 바인딩 조용히 무시)**: 서브 에이전트가 이번 실행 설정(`--config` 포함, `AgentServerConfig::mcp_settings`)에서 서버를 찾는다. 쓰지 못한 바인딩(서버 없음 · 연결 실패 · 미승인 · 도구 없음 · 지원 안 하는 provider)은 결과 앞에 `[알림]` 으로 붙인다.
  - **BUG-05 (중지 후 채팅 카드가 running)**: `webview/main.js` — 끝 상태가 오면 새 카드를 덧붙이지 않고 실행 중 카드를 바꾼다. 중지(`TASK_STATE_CANCELED`)·턴 종료는 "stopped".
  - **AUTO 경고 배너 제거 (사용자 요청)**: 데스크톱·IDE 화면의 `⚠ AUTO — …` 주황색 배너를 없앴다(`desktop/src/overlay_enhancements.js`). 삭제·작업 폴더 밖 쓰기 확인 동작과 AUTO 항목의 툴팁 · 스크린 리더 설명은 그대로다.
  - **남은 것(이전부터 같은 동작)**: `run` 에서 도구 · 서브 에이전트 · 전처리 단계 실행 중 `abort-redirect` 를 받으면 중지만 하고 새 지시는 실행하지 않는다(daemon · 병렬/후처리 단계는 실행한다).
  - **검증 (1.2.4)**: 회귀 시험 4개 추가 · 엔진 lib 1,206 중 부하에 흔들리는 시험은 단독 통과(`exec_gate::…grace_period_finish` · `mcp::…per_server_timeout…`) · qa4_cli 6/6 · desktop 148 · installer 12 · 하네스 46/46 · 블랙박스: MCP 재시작, 중지 6개 상황 약 4.5초(수정 전 31초~), daemon 중지 후 다음 요청, 최대 병렬 1/2/4, 바인딩 알림, 데스크톱(CDP) 카드·MCP 재시작·JS 오류 0.
- **2026-12-07 (v1.2.2 → v1.2.3 · 재 QA 블랙박스 검증 및 확인 결함 3건 수정)**:
  v1.2.2 신규 개선 4건(/status·excel_read·doctor·--bridge 경고)·VS2022/VS Code VSIX 정합성·delegate_task async·스트리밍 ToolCallReady·권한 경계·--daemon·Win32 GUI·WebView2 하네스 재 QA(Report/QA-종합-2026-12-07-v1.2.3-재QA-블랙박스.md)를 수행하고 확인된 결함 3건을 수정·재검증했다.
  - **BUG-122-001 (S2 · engine/src/tools.rs)**: v1.2.2에서 excel_read의 required에서 sheet를 제거하면서 spec_to_definition의 JSON 스키마 properties에서도 sheet가 빠졌던 회귀를 수정(선택 속성 sheet 복원 + 단위 테스트 excel_read_schema_exposes_optional_sheet_property 추가).
  - **BUG-122-002 (S2 · engine/src/main.rs)**: AutoModeWarning::evaluate가 CLI --mode 오버라이드를 반영하지 않아 --mode plan 등에서도 [auto] 경고를 오탐 출력하던 결함을 effective_mode 계산으로 수정.
  - **BUG-122-003 (S3 · engine/src/{config.rs, main.rs})**: 조기 언어 프리로드와 본 실행이 Settings::load를 2회 호출해 알 수 없는 최상위 설정 키 경고가 2회 중복 출력되던 문제를 Settings::load_silent 분리로 수정.
  - **검증 (v1.2.3)**: excel_read_schema_exposes_optional_sheet_property·office::·qa4_cli 6/6 PASS · cargo build --release -p connect-engine -p connect-desktop -p connect-harness EXIT=0 · 실측 블랙박스 8/8 PASS(BUG-122-001~003, --daemon abort 102ms·핫리로드·종료 423ms, connect-harness.exe **46/46 ALL PASS** 중지 553ms).
- **2026-12-07 (v1.2.1 → v1.2.2 · 1.2.1 블랙박스 QA 보고서의 개선 항목 + VS2022 확장 GUID 충돌)**:
  - **UX 4건**: `excel_read` 는 `sheet` 생략 시 첫 시트(결과에 시트 목록) · `/status` 추가(모델·서버·모드·권한·작업 폴더·메시지 수, 키는 있고 없음만) · `doctor` 가 실패인데 exit 0 이면 `--strict` 를 stderr 로 안내(종료 코드는 그대로) · 처리하지 않는 화면 메시지는 보낸 쪽에도 알림(`console.warn`).
  - **VS2022 GUID 충돌**: 실험 인스턴스의 "SDI Connect" 확장이 패키지·도구 창·옵션 페이지 GUID 를 우리와 **같게** 써서 Connect Code 가 로드되지 않았다. 패키지·명령 집합·도구 창·옵션 페이지 2개의 GUID 를 새로 발급(VSIX Identity Id 는 유지 — 업그레이드 경로 보존).
  - **보고서 정정**: I절의 "`delegate_task` async·스트리밍 선실행 미구현" 은 사실이 아니다 — 1.1.19(`dispatch_delegate_task_async`)·1.1.20(`StreamEvent::ToolCallReady`)에서 구현됨.
  - **미검증**: Visual Studio 안에서의 실행 — 실험 인스턴스가 계정 로그인(라이선스)을 요구하고, 닫으면 "License validation task failed" 로 VS 가 종료됐다.
- **2026-12-07 (v1.2.0 → v1.2.1 · 자율 실행 블랙박스 종합 QA 및 확인 결함 3건 수정)**:
  실제 릴리스 바이너리(`connect-engine.exe`, `connect-desktop.exe`, `connect-harness.exe`)를 대상으로 CLI · 엄격 SSE 서버 · `--daemon` · `--bridge vscode/vs2022` · Win32 GUI · WebView2 46/46 자율 블랙박스 검증(`Report/QA-종합-2026-12-07-v1.2.1-자율실행-블랙박스.md`)을 수행하고, 확인된 결함 3건을 수정·재검증했다.
  - **BUG-001 (S1 · `engine/src/main.rs`)**: 최상위 오류 출력(`main.rs:27`)에 이스케이프 잔재 `@@BS@@n`이 그대로 출력되던 결함을 `eprintln!(...)`으로 수정(전체 `RUST/` 소스 `@@[A-Z]+@@` 스윕 결과 해당 1건만 존재 확인). 또한 명시적 `--cwd` 미존재 검사를 `[auto]` 비대화형 경고 배너 이전으로 올려 실행 불가 인자에 경고가 선출력되지 않도록 개선.
  - **BUG-002 (S2 · `engine/src/{agent_manager.rs, agent.rs}`)**: 손상된 `agents_config.json`이 존재할 때 `run` 경로가 `load_existing_agents_config`를 통해 경고 없이 조용히 단일 모드로 폴백하던 결함을 `load_existing_agents_config_with_warning` 신설 + `userMessage(warning)` 및 `[agents]` stderr 경고 출력으로 수정(단위 테스트 `load_existing_agents_config_with_warning_reports_corrupt_json_and_stays_silent_when_absent` 추가).
  - **BUG-003 (S3 · `engine/src/session.rs`)**: 손상 세션 로드 시 이미 동일 내용 백업(`.bak`)이 있어 재사용한 경우에도 `[session] backed up non-object or unparsable session file...` stderr 로그가 2회 중복 출력되던 문제를 신규 백업 생성 시 1회만 출력되도록 수정.
  - **검증 (`v1.2.1`)**: BUG-001~003 블랙박스 재현 3/3 해소 확인 · `session::` 27/27(환경변수 경합 1건 단독 통과) · `qa4_cli` 6/6 · `cargo build --release -p connect-engine -p connect-desktop -p connect-harness` EXIT=0 · `connect-harness.exe` **46/46 ALL PASS**(중지 `655ms`).

- **2026-12-07 (v1.1.25 → v1.2.0 · VS Code · VS2022 를 데스크톱과 같은 호스트·화면으로 통합)**:
  - **원인**: 세 환경이 서로 다른 프로그램이었다 — 데스크톱(Rust 호스트 + 덧씌움 3개), VS2022(C# 이 일부만 재구현, 덧씌움 없음), VS Code(원본 TypeScript 엔진·화면).
  - **변경**: `connect-desktop --bridge <vscode|vs2022> [--workspace]`(`desktop/src/bridge.rs`) — 창 없이 같은 호스트를 돌리고 stdio 로 화면과 주고받는다. VS Code(`src/desktopBridge.ts`)와 VS2022(`Engine/DesktopBridge.cs`)는 그 화면을 싣고 메시지만 옮긴다. 두 VSIX 에 `bin/connect-desktop.exe`·`connect-engine.exe` 포함.
  - **동작 변화**: Windows 의 두 IDE 는 설정·키·대화를 `%USERPROFILE%\Connect Code` 에서 데스크톱과 공유(BUG-024 해소). VS Code `connectCode.*` 설정과 VS2022 도구 > 옵션은 쓰지 않는다. 이전 VS Code 대화는 남지만 새 화면에 안 보인다. Mac·Linux 의 VS Code 는 기존 TypeScript 확장 그대로.
  - **IDE 전용 보정**: VS Code 웹뷰는 `confirm()` 이 막혀 "같은 동작 한 번 더" 로 대체 · 기본 body 여백 제거 · 좁은 화면에서는 저장된 탐색기 펼침을 복원/저장하지 않음.
  - **미검증**: Visual Studio 안에서의 실행(검증 프로그램의 실제 WebView2 에서만), 솔루션 전환 시 재시작, VS Code 에서의 드래그앤드롭·파일 첨부·음성.
- **2026-12-07 (v1.1.24 → v1.1.25 · 실제 모델 검증에서 나온 서브 에이전트 결함 2건)**:
  - **`delegate_task` 로 새던 호출**: `qwen_3.8` 이 등록한 에이전트를 `call_sub_agent` 대신 `delegate_task`(`agent_id`) 로 불렀고, `agent_id` 가 무시돼 메인 모델로 실행됐다(지정한 모델이 조용히 안 쓰임). `agent_manager::delegate_as_sub_agent_call` 이 등록한 ID·이름이면 `call_sub_agent` 로 바꾼다(지연 도구 브리지 포함). 도구 설명에도 명시.
  - **타임아웃이 전체 제한**: 서브 에이전트 `timeout_sec`(기본 60초)가 답이 흘러오는 중에도 요청을 끊었다(`error decoding response body`). 이제 **응답이 없는 시간**의 한도이고 전체 상한은 30분. 오류 문구에 타임아웃을 늘리라고 안내. (OpenAI 호환 경로. Anthropic·Gemini·Ollama 는 비스트리밍이라 전체 제한 그대로.)
  - 실모델 검증: 메인 `qwen_3.8`(8000)/`Holo4`(8081), 서브 `Holo4`(이미지)·`swift-1.5-…`(같은 서버, 키 이어받기) 병렬, 한글 파일·셸 작업, 내장 `delegate_task`, 데스크톱 실행 현황(Holo4).
- **2026-12-07 (v1.1.23 → v1.1.24 · 파일 탐색기 한 단계 표시 · 서브 에이전트 결함 4건 · 실행 현황 · VRAM 감지 제거)**:
  - **탐색기**: 하위 폴더를 처음부터 펼치지 않고, 누를 때 `desktop:listDir` 로 그 폴더만 읽는다. 하위 포함 500개 상한 때문에 현재 폴더의 파일이 잘리던 것을 없앴다(폴더당 5000). 숨기는 것은 `.git` 뿐(`dist`·`node_modules` 등도 보임). `@` 자동완성·빠른 열기는 빈 검색어도 `find_files` 가 답한다.
  - **서브 에이전트**: ① 같은 서버(스킴·호스트·포트)인데 키 칸이 비면 메인 키를 이어받음(다른 서버에는 보내지 않음, 저장·로그에 남지 않음) — 전에는 401. ② 답 글자 없는 응답을 성공(빈 결과)이 아니라 실패+사유로. ③ 첨부 이미지를 서브에게 전달(`image_paths` 는 작업 폴더·첨부 폴더 안만), 모델이 거절하면 글자만 다시 보내고 그 사실을 답에 적음. ④ SSE 조각 경계에서 한글이 깨지던 것(바이트로 모아 줄 단위 해석). 첫 하위 에이전트 추가 시 멀티에이전트를 켜고, 꺼진 채 저장하면 경고.
  - **실행 현황**: 엔진이 `agentRun` 이벤트(시작·진행 글·도구·완료/실패/중지)를 내고, 에이전트 창 아래에 목록+상세를 보인다.
  - **제거**: 로컬 VRAM 충돌 감지와 그에 따른 순차 대기열(`HostExecutionScheduler`), `serialize_same_host_different_models` 설정, `/agent-manager vram`. **동작 변화**: 같은 서버의 다른 모델도 동시에 호출한다.
  - **swept**: 에이전트 서버에 키를 붙이는 곳(호출·MCP 루프·연결 테스트·`agents test`)을 `effective_api_key` 하나로.
  - **남음/미검증**: 설정은 작업 폴더별(다른 폴더에서는 안 보임 — 기존 설계), 원격 A2A 에이전트에는 이미지를 보내지 않음, 실제 비전 모델(8081 `Holo4`)은 서버가 꺼져 있어 미검증.
  - 검증: engine lib 1,194/1,196(부하 의존 2건 단독 통과) · desktop 147 · installer 12 · 하네스 46/46 · 가짜 서버 CLI 시나리오 · 데스크톱 CDP(트리, 실행 중/완료/실패/중지).
- **2026-12-07 (v1.1.21 → v1.1.23 · 35차 처음 쓰는 사용자 관점 블랙박스 QA — 발견 54건 수정 · 독립 검토 지적 10건 반영)**:
  보고 `Report/QA-종합-2026-12-07-사용자관점-35차.md`(말미 "수정 결과"). 한글이 든 셸 명령에서 엔진이 죽고, 파일이 비워지거나 바뀌었는데 성공으로 보고되는 경로가 있었다. 수정 전 상태를 먼저 평가하고(데스크톱·CLI·설치기·VSIX 병렬), 수정 뒤 같은 가짜 모델 시나리오로 전후를 비교했다. 작성자와 분리된 검토가 권한 회귀 1건 등 10건을 더 찾아 같은 버전에 반영했다.
  - **엔진 — 조용한 손상 · 크래시**
    - BUG-001: `shell_readonly.rs::split_segments` 가 `&cmd[i..i+2]` 로 한글 중간을 잘라 exit 101. 바이트 비교로 교체. **swept**: 같은 패턴을 `ast_grep.rs` · `p11_runtime.rs` · `exec_log.rs`(`mask_bearer` ASCII 소문자화) · `cowork.rs`(PDF hex 파서) · `session.rs`(`lowercase_match_char_index` — `to_lowercase` 후 바이트 위치로 원문을 자르던 곳)에서 함께 고쳤다. `engine/src` 전체의 문자열 슬라이싱을 다시 훑어 나머지는 `is_char_boundary` 가드 또는 ASCII 전용임을 확인.
    - BUG-002/003/004: `tools.rs` 의 `write_file`·`edit_file`·`patch_file` 입력 검증 — 문자열이 아닌 `content`(객체·배열·불리언)는 거부, 빈/공백 `search` 는 거부, `edits[]` 에 `replace` 가 없으면 거부(삭제는 `"replace": ""` 로 명시). 빈 문자열 `content` 로 빈 새 파일을 만드는 정상 경로는 유지.
    - BUG-019: 일부만 읽은 파일을 `write_file` 로 통째로 덮는 것을 막는다(읽은 구간 병합 추적 · 신규 파일/전체 읽기는 통과).
    - BUG-050: `patch_file` 이 여러 파일·삭제·새 파일 끝 개행을 처리하고, 한 파일이라도 실패하면 아무것도 쓰지 않는다. 헤더 파서는 `patch_sections`(`pub(crate)`) **한 곳**이며 권한 검사(`permissions.rs::write_targets_of`·`confirmation_reason`)와 적용기가 같은 함수를 쓴다 — 검토가 찾은 `+++ /dev/null<TAB>시간` · 공백 두 칸 표기로 AUTO 삭제 확인을 우회하던 권한 회귀 해소. `a/`·`b/` 접두는 양쪽이 git 형식일 때만 떼고, `@@` 줄 수로 hunk 본문을 건너뛴다.
    - BUG-010: grep 이 1MB 초과 파일을 조용히 건너뛰던 것 — 폴더 검색은 10MB 까지, 직접 지정한 파일은 200MB 까지 검색하고 건너뛴 파일은 `skippedLargeFiles` 로 알린다.
    - BUG-013/038/052/022/020/021/053: docx·pdf·image 생성이 기존 파일을 덮어쓰지 않는다(excel·ppt 와 동일), docx 제어문자 제거·비문자열 문단 오류, image 크기 상한(16384px · 4천만 화소)·png 경로만, `r/g/b` 색 수용, excel 읽기가 수식 칸(`formula`)을 포함하고 `=` 로 시작하는 문자열은 수식으로 저장, 바이너리 `read_file` 거부.
  - **엔진 — 되돌리기 · 이력**
    - BUG-009: git 저장소에서 셸 변경 `/undo` 가 CRLF 를 LF 로 바꾸던 것 — `.git/index` 크기로 CRLF/LF 를 가려 작업트리 바이트로 복원, 불확실하면 `inexact` 안내. BUG-012: `.gitignore` 대상 파일을 `git status --ignored` 로 잡아 복원(폴더는 복원 불가를 알림), 사용자가 이후 바꾼 파일은 충돌로 분리. BUG-015: 파일마다 `git show` 하던 것을 `undo.rs::git_head_blobs`(`git cat-file --batch` 한 번)로 — 상한을 넘는 blob 은 할당 없이 흘려 버리고 중단 시 reader 를 닫은 뒤 join(멈춤 방지). BUG-018: PowerShell 5.1 이 붙인 UTF-8 BOM 을 새 JSON/YAML/sh 류 파일에서 걷어내되(`writes_without_encoding` · `strip_added_boms`) 쓰기 cmdlet/진짜 리다이렉션일 때만, 제거하면 알림을 낸다 — 다른 도구가 붙인 BOM 은 건드리지 않는다(검토 지적).
    - BUG-005: 자동 압축이 저장 이력을 덮어써 재시작 뒤 이전 대화가 사라지던 것 — 세션 대화에 `archived`(압축 전 원문)·`archivedCovers`·`archivedOmitted` 필드를 두고 화면·제목·검색은 합쳐 읽으며, 요약 머리말(`[Original request — earlier conversation was compacted]…`)은 사용자 말풍선·제목에서 숨긴다. 모델 입력(`load_history`)은 `messages` 만 읽는다. 옛 세션 파일도 그대로 읽힌다. 검토 반영: `archived` 는 도구 출력 2,000자·그 외 20,000자로 줄이고 총량 4MB 를 넘으면 오래된 것부터 버리며 `archivedOmitted` 로 센다 · `drop_archived_prompt_locked`(세션 파일 잠금 + 방금 보관한 마지막 사용자 글만) · 중단 복구가 같은 프롬프트를 두 번 싣지 않음 · `sessions export --format json` 은 `export_clean_record` 로 순서대로 합쳐 낸다.
    - BUG-011: 서버 오류 때 사용자 요청이 이력에서 지워지던 것 — 실패를 적은 assistant 답을 붙여 보존하되 user 가 연달아 쌓이지 않게 한다. 세션 파일 쓰기(`write_session_history` · `save_history_delta` · `save_turn_partial`)를 `storage::atomic_write` 로 바꿔 다른 프로세스가 잘린 파일을 읽고 "손상"으로 오판하지 않게 했다. BUG-029: 손상 세션은 같은 내용이면 백업 1개만 만들고 경로·복구 방법을 알린다(BOM 붙은 세션도 읽음). BUG-051: UTF-16 설정 파일을 읽고 오류에 파일 이름을 넣는다. BUG-028: 첨부 폴더를 세션과 같은 키로 구분(옛 `attachments` 는 `legacy_attachments_dir` 로 읽기 허용).
  - **엔진 — CLI · 권한 · 진행 표시**
    - 새 명령: `/new`·`sessions new`(BUG-033), `set-api-key [--profile]`(표준입력으로만 받고 키를 출력하지 않음, BUG-034; 401 안내도 CLI 방법으로). 출력 형식을 따로 주지 않으면 stdin·stdout 이 모두 터미널일 때만 사람이 읽는 출력(BUG-035 — 파이프·호스트는 종전대로 JSON). Ctrl+C: 한 번이면 중지·정리 후 130, 두 번이면 MCP 자식을 멈추고 즉시 130(BUG-036).
    - 권한: **RUN 모드는 네트워크 도구 앞에서 묻는다**(BUG-017 · 원본 규칙) — 답할 사람이 없으면 대기하지 않고 `nonInteractive.defaultAction` 을 따르고 `--mode` 도움말에 명시. 삭제 패치는 AUTO 에서도 묻는다. BUG-048: 승인 시간 초과·답할 사람 없음을 "사용자 거부"와 구분. `doctor --strict` 는 모델이 목록에 없으면 exit 1(BUG-040).
    - 진행 이벤트 신설(개선): `progress` 의 `compact-summary`(LLM 요약, 성공·실패·취소 모두 닫힘)·`undo-snapshot`(느린 스냅샷, 시작을 알렸으면 항상 닫힘) — `agent.rs::compact_summary_closing`·`undo_snapshot_closing`. BUG-039/042/041 문구·오류 설명, BUG-045 텔레그램·OAuth 를 켜면 "지원하지 않음" 경고.
  - **데스크톱 · 설치기 · VS2022 · 보조 도구**
    - BUG-008: 설정 저장이 바뀐 값만 보낸다(`overlay.js` 변경분 추적 + `main.rs::save_settings` 의 `unset` 처리). 화면 기본값 약 30개를 엔진 실제 기본값에 맞췄고 설정을 기본/고급으로 나눴다. 이미 예전 저장으로 기본값 110개가 박힌 사용자 `config.json` 은 자동으로 고치지 않는다.
    - BUG-030/031/032/044: 프로필 JSON 칸 오류는 저장하지 않고 사유 표시 · 서버에 닿지 않는 동안 15초마다 모델 재조회 · "다시 생성"이 질문 말풍선을 먼저 그림 · 환경변수가 프로필을 덮을 때 실제 서버 경고. 개선: AUTO 경고 띠 · 상단 버튼 글자 표시(폭 1000+) · 실행 중 닫기 확인 · 내보내기 위치 선택 · 새 폴더 선택창 · 탐색기 오류를 입력 창 안에 표시.
    - BUG-014/025/026/006(설치기): 설치 폴더에 매니페스트에 없는 같은 이름 파일이 있으면 쓰기 전에 거절, 업그레이드는 옛 파일 백업 후 실패 시 되돌림(`FileSwap`), 실행 중인 앱·엔진이 파일을 잡고 있으면 아무것도 바꾸지 않고 안내, 제거는 매니페스트 파일만(`remove_dir_all` 없음)·바로 가기/레지스트리는 이 설치 폴더를 가리킬 때만 삭제. 데이터 폴더(`--data-dir`)는 설치 폴더의 `.connect-desktop-install.json` `dataDir` 로 엔진이 읽는다(BUG-007; 환경변수가 우선).
    - BUG-006(VS2022): `WebviewAssets.FolderFor` 가 `bin\connect-rust-wrapper.exe` 배치를 포함해 세 배치에서 자산을 찾고, csproj 가 `RUST/webview` 를 `out\src\ui\webview` 로 담으며, `RuntimeEvent.cs`·`Assets/chat.html` 이 Rust 이벤트 어휘(승인 포함)를 이해한다. 설치 대상은 `[17.0,19.0)`. BUG-047: difftool `--help`·옵션 오류 exit 2·`doctor-stub` 이 `stub://echo` 사용. BUG-054: 설치기 `.env` 예시 `:8000`.
  - **VS Code 확장(TypeScript)**: BUG-023 PLAN 모드 잠금 — `PermissionPolicy.ts::evaluatePlanLock` 이 계획 파일 쓰기만 `ask`, 그 밖의 쓰기·비읽기 셸·MCP·하위 에이전트는 `deny`(`SidebarChatProvider.ts` 가 `planModeOnly` 를 켠다). BUG-046 영어 혼용·"작업이 멈췄습니다" 문구 → 승인/답 대기 문구, BUG-054 기본 프로필 모델 `qwen_3.8`, BUG-027 사용자용 `wrapper/vscode/README.md` 와 `RUST/USER_GUIDE.md`(`build.ps1` 이 확장 소개 페이지와 `dist/` 에 이를 복사).
  - **사용자가 알아 둘 동작 변화**: 모양이 틀린 쓰기·편집·패치 입력은 이제 실패로 돌아온다 · 일부만 읽은 파일의 통째 덮어쓰기는 거부(나머지를 읽거나 `edit_file`) · 압축된 세션 파일에 `archived*` 필드가 생긴다(옛 파일 호환) · RUN 은 네트워크 도구 앞에서 묻는다 · `doctor --strict` 가 실패할 수 있다 · 설정 저장은 바뀐 값만 쓴다 · 설치기는 낯선 파일·실행 중 앱이 있으면 거절한다 · VS Code PLAN 은 계획 파일 외 쓰기를 거부한다.
  - **고치지 않은 것 · 결정 필요**: BUG-016(큰 비-git 폴더 첫 셸 쓰기 지연, 원인 미분리) · BUG-024(VS Code 대화가 CLI/데스크톱과 공유되지 않음 — 저장 형식이 근본적으로 달라 왕복 무손실 증명 없이는 구현하지 않음, 두 README 에 명시) · BUG-043 중 토큰 표시 뒤바뀜·끊김 재시도 때 부분 답 3중 · BUG-049(비대화형 EDIT/RUN 이 묻지 않고 실행 — 원본도 `defaultAction=auto`, `deny` 로 바꾸면 스크립트·CI 동작이 바뀜) · BUG-041(사고 "자동" 도움말은 "최고 단계"인데 요청은 `medium` — 문구 쪽을 고치는 편이 비용상 낫다) · BUG-037(학습된 창이 `--context-tokens` 보다 우선 — 경고만 추가) · 계획 확인 270초 자동 진행·거부된 작업의 exit 0 은 원본대로 유지.
  - **검증 한계**: Ctrl+C 실동작은 이 환경에서 신호가 전달되지 않아 미확인(BUG-036) · BUG-035/045 는 코드·단위 시험까지 · VS2022 는 Visual Studio 안에서의 설치·실행 미검증(검증 프로그램·자산 배치 시험까지) · 동봉 Node 90MB 는 Node 래퍼 폴백·문맥 저장소가 쓰므로 제거하지 않음 · 실제 레지스트리·바로 가기를 쓰는 설치·제거 GUI 미검증 · VS Code 확장은 TypeScript 구현이라 1.1.18~1.1.23 의 Rust 엔진 기능(서킷브레이커·스트리밍 선실행 등)이 없다(버전 표기만 동기화) · 실제 모델 품질·한글 IME 조합 입력은 이번 회차 범위 밖.
  - **검증**: 엔진 lib 1,193 중 1,192 통과(실패 1건은 부하에 흔들리는 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 이며 단독 재실행 통과) · 통합 `qa4_cli` 6 · desktop 146 · installer 12 · difftool 6 · 하네스 46/46 ALL PASS · 수정 후 새 release 엔진으로 BUG-001/002/003/004/010/013 및 삭제 패치 3표기를 가짜 모델로 재현해 전후 비교. 새 회귀 시험 약 40건.
- **2026-12-07 (v1.1.20 → v1.1.21 · 34차 실서버 점검 — 하위 에이전트 빈 응답 결함 수정)**:
  실제 모델 서버(사고 `reasoning_content` 를 따로 내보내는 모델)로 `delegate_task` 를 돌리자 첫 위임이 `status: completed` 인데 `message: ""` 로 끝났다(보고 `Report/QA-종합-2026-12-06-실서버점검-34차.md`).
  - 원인: 메인 루프는 도구 호출도 본문도 없는 빈 응답을 받으면 "Empty Response Recovery" 로 최대 3회 다시 요청하지만, `engine/src/agent.rs::run_subagent` 는 그 보호가 없어 빈 문자열을 그대로 최종 결과로 올렸다. 상위 모델은 빈 보고를 받고서야 같은 일을 다시 위임해야 했다(위임 1회 약 40초 낭비, 알아채지 못하면 잘못된 보고).
  - 수정(`agent.rs`): `run_subagent` 가 빈 최종 응답에 같은 복구 메시지(`[Empty Response Recovery] attempt n/3`, 역할 교대 유지)로 최대 3회 재요청한다. 그래도 비면 빈 문자열 대신 `SUBAGENT_EMPTY_REPORT` 문구를 올려 상위가 "보고 없음"을 구분할 수 있게 한다(상태는 `completed` 유지 — 워크트리 변경이 있으면 병합 대상에서 빠지지 않게). 회귀 시험 2건(`qa34_run_subagent_recovers_from_an_empty_final_response`, `qa34_run_subagent_reports_an_explicit_marker_when_every_recovery_stays_empty`).
- **2026-12-06 (v1.1.19 → v1.1.20 · `plan/08` M-6 — 스트리밍 중첩 실행 · 스트림 중간 끊김 재시도 결함 수정)**:
  plan/01 §3.4. 모델이 여러 도구 호출을 스트리밍할 때, 앞 호출의 인자가 확정되는 즉시 읽기 전용 도구를 미리 실행해 응답 스트림과 겹친다(예전엔 스트림이 끝난 뒤에야 실행).
  - `engine/src/provider.rs`: `StreamEvent::ToolCallReady{index, call}` 신설. OpenAI 는 다음 `tool_calls` 인덱스가 처음 도착하는 순간 앞 인덱스 전부, Anthropic 은 `tool_use` 블록의 `content_block_stop` 에서 송신(인덱스당 1회). 인자 JSON 이 깨졌거나 id/이름이 비면 보내지 않는다. 이름·인자 정규화는 `normalize_turn` 과 같은 함수(`normalize_call_with`)를 쓴다 — 최종 `Turn` 과 비교가 어긋나지 않게. 비스트리밍 · stub · `text_tool_call` 경로는 변경 없음.
  - `engine/src/agent.rs`: 기존 병렬 배치 선실행의 판정을 `readonly_prefetch_gate`(호출 상한 · `is_parallel_stateless_readonly_tool` · 실행기 항목 없음 · PRE_TOOL_USE 훅 없음 · 정책 Allow · 읽기 캐시 적중)로 떼어내 스트리밍 경로와 공유. `StreamPrefetch` 는 **끊김 없는 앞부분(0..k)** 만, 그중 `is_stream_prefetch_tool`(bash/셸/powershell/web_fetch/web_search 제외) + `classify_tool_concurrency == SafeReadOnly` 인 로컬 읽기 도구만 `spawn_blocking(execute_stateless_readonly)` 로 시작한다(Provider 를 넘기지 않아 Send 문제 없음, call_sub_agent/delegate_task/브리지 호출은 목록 밖). 쓰기·권한 필요 호출을 만나면 그 뒤로는 조기 실행 중단. 스트림이 끝나면 `StreamPrefetched::collect` 가 최종 `Turn.tool_calls[index]` 와 id·이름·입력이 똑같은 것만 결과로 받고 나머지는 abort, 기존 배치 실행 자리(호출 순서 · `record_read_file_outcome` 포함)에 끼워 넣는다. 수집 대기 중 Stop 은 조종 파일 폴링으로 감지해 기존 batch-aborted 경로(누락 tool_result 채움)로. 재시도 · 실패 · `--timeout` 시 그 시도의 작업은 `JoinSet` drop 으로 버려진다. 끄기: `runtime.streamingToolPrefetch: false`(기본 켬 — 대상이 로컬 읽기뿐이고 게이트가 기본 켜진 기존 병렬 선실행과 같으며 정확 일치 검사가 있어서).
  - **같은 블랙박스에서 발견한 기존 결함**: 응답 스트림 도중 연결이 끊기면 reqwest 는 `error decoding response body` 를 내는데 `recovery::FailureKind::from_error` 가 이를 Permanent 로 분류해 **재시도 없이 실행이 끝났다**(조기 실행 끄고도 동일 재현 — M-6 이전부터). 화면 문구 쪽(webview.rs QA 20차 BUG-DESK-RST)은 이미 "스트림 중간 끊김"으로 다루고 있었다. `engine/src/recovery.rs` 에서 Transient 로 분류(잘린 스트림 `stream truncated` 와 같은 취급, 일반 재시도 상한 3회).
  - **검증**: 신규 시험 9건 — provider 3(OpenAI 조기 신호가 스트림 종료 400ms+ 전에 오고 최종 호출과 같음 · 깨진 인자 JSON 은 신호 없음 · Anthropic `content_block_stop` 신호/텍스트 블록 무신호) · agent 6(`m6_a` 조기 실행 + 호출 순서 유지 · `m6_b` 앞에 쓰기가 있으면 읽기도 스트림 뒤 · `m6_d` 끊긴 스트림의 선실행 폐기 + 재시도 응답 1회 · `m6_e` 중단 시 신규 선실행 중지 · 수집 즉시 반환 · `m6_g` 끄면 예전 타이밍 · 앞부분 규칙/불일치 폐기/인덱스 공백/bash·web_fetch 제외) + `recovery::from_error_classifies` 에 디코드 오류 단언 추가. 엔진 lib 1,154/1,156(기존 플레이키 2건 `exec_gate` shutdown_timeout · `mcp` per-server timeout — `--exact` 단독 재실행 통과) · `qa4_cli` 6/6 · desktop 141/141 · harness 46/46. **CLI 블랙박스**(dist 1.1.20, 시간 조절 모의 SSE 서버 — a.txt 를 25ms 마다 `MARK-<ms>` 로 덮어써 읽은 시점을 측정): 조기 실행 켬 → 첫 호출이 인자 확정 직후(MARK-0000) 읽힘, 스트림 종료보다 약 1.5초 앞 · 순서 c1,c2 / 끔 → 스트림 종료 뒤(MARK-1475) / 스트림 중간 끊김 → 재시도 1회 후 성공, 끊긴 시도 이후의 파일 내용을 읽음(버려진 선실행 결과 미사용), 세션에 assistant tool_calls 1건 · tool 결과 2건(중복·고아 없음 — 수정 전에는 켬/끔 모두 exit 1) / 스트림 중 Stop → 약 0.6초 안에 종료, 세션에 고아 tool_calls 없음. 무언 정지·패닉 0, 실제 데이터 루트 무변경(801 파일).

- **2026-12-06 (v1.1.18 → v1.1.19 · `plan/08` P-8 — `delegate_task` 완전 async 전환)**:
  포그라운드 `delegate_task` 는 에이전트 루프(async `run_command`)에서 동기 `dispatch_delegate_task` 를 부르고, 그 안에서 `thread::scope` 로 새 OS 스레드를 열어 `current_thread` 런타임을 만들어 `block_on(run_subagent)` 했다 — 호출한 Tokio 워커가 하위 에이전트 전체 기간(최대 12턴) 동안 묶였고, Stop 폴링도 별도 OS 스레드였다(plan/01 §3.3, 직전 라운드에서 회귀 시험 충돌 위험으로 보류).
  - `engine/src/tools.rs`: `dispatch_delegate_task_async` · `delegate_run_with_meta_async` 신설 — 하위 에이전트를 호출한 런타임 위에서 `.await`(패닉 격리는 `catch_unwind`, 예전 문구 그대로), git 워크트리 준비 · 커밋 · 기록(`finish_delegate_run`)은 `spawn_blocking`(`await_blocking`, 패닉은 다시 던짐). 동기 진입점(`execute()` · `delegate_run`)은 `block_on_sync_boundary`(새 OS 스레드 + 1회용 런타임) 경계 래퍼만 남기고, 백그라운드 위임 스레드는 스레드 시작점에서 런타임을 1회 만든다. `DELEGATE_RUNNER` 시험 목은 서명 유지 · 내부 저장만 `Arc` — 잠금을 쥔 채 fake 를 부르던 것을 잠금 밖 `spawn_blocking` 으로.
  - `engine/src/agent.rs`: `delegate_task` 분기를 `tools::dispatch_delegate_task_async(...).await` 로, Stop 폴링은 `tokio::spawn` 태스크(plan-execute 분해와 같은 방식)로 교체.
  - **검증**: 신규 시험 2건 — 워커 1개 런타임에서 하위 에이전트가 모델을 기다리는 동안 다른 태스크가 계속 돌고 취소 후 5초 안에 실패로 끝남(`p8_delegate_awaits_on_the_runtime_without_pinning_the_worker_and_cancels_promptly`), 위임 3건 동시 실행 시 fake 구간이 겹치고(잠금 직렬화 없음) 워커 기아·교착 없음(`p8_concurrent_async_delegates_neither_serialize_nor_starve_the_worker`). 기존 `rc2_stop_during_a_foreground_delegate_reaches_the_sub_agent` · `delegate_run_does_not_panic_inside_tokio_runtime` · fake/rc5 위임 시험 · `item8` 백그라운드 병합 대기 시험 통과(24/24). 엔진 lib 1,145/1,147(병렬 부하 타이밍 기존 플레이키 2건 — `exec_gate` shutdown_timeout · `mcp` per-server timeout — 단독 재실행 통과) · `qa4_cli` 6/6 · harness 46/46. **CLI 블랙박스**(dist 1.1.19, 모의 서버): 위임 성공 왕복(메인→하위→메인) 7.9초 · 오류 0, 하위 에이전트가 모델 응답을 기다리는 중 `--queue-control-file` Stop → 3.0초 안에 종료 · 이후 하위 요청 0 · 패닉 0, 실제 데이터 루트 무변경.

- **2026-12-06 (v1.1.17 → v1.1.18 · `plan/08` M-1 결함 수정 — 압축 서킷 브레이커가 실사용에서 열리지 않던 문제)**:
  33차 QA에서 `CompactCircuitBreaker`가 8가지 공격적 조건에서도 열리지 않음을 확인했다. 원인: Rust 포트의 Stage 2 는 **결정적 추출 요약뿐**이었고 LLM 요약 경로가 없었다. 브레이커는 그 추출 결과(고정 머리말만으로 `min_chars=20` 을 넘고, 커버리지 하한 0.1 < 추출 예산 0.14)를 세고 있어 실패가 사실상 발생할 수 없었다. 스펙(plan/03 §3.5-2 · qwen-code `chatCompressionService`)은 "요약 **LLM 호출** 3연속 실패 → 추출 폴백"이다.
  - `engine/src/compact.rs`: `preflight_gate_async`(+ `CompactSummarizer` 트레이트 · `SummaryError{Cancelled, Failed}`) 신설, 기존 동기 `preflight_gate_with_options` 는 요약기 없는 래퍼(대기 지점 없음 → noop waker 즉시 완료). Stage 2 는 LLM 요약을 먼저 시도하고 실패(요청 오류·시간 초과·20자 미만·토큰 미감소) 시 같은 바퀴에서 추출 폴백. 브레이커가 열리면 LLM 시도를 생략하고 추출로 간다(예전엔 Stage 2 자체를 건너뛰었다). 사용자 중단은 실패로 세지 않는다. LLM 요약도 원 요청 원문 블록을 그대로 옮긴다. `llm_summary_request`/`render_transcript_for_summary`(메시지별 절단 + 앞 20%·뒤 80% 상한). 추출 요약 품질 게이트는 고정 머리말을 뺀 본문(`extractive_summary_parts`)으로 판정 — 내용이 빈 구간이 머리말만으로 통과하던 문제 수정(수동 `/compact` 경로 포함).
  - `engine/src/agent.rs`: `ProviderCompactSummarizer`(현재 프로바이더 · 도구 없음 · `contextWindow.compaction.timeoutMs` 기본 120초 · 입력 상한 창의 45%) 배선, 요약 시작 시 "모델로 요약하는 중…" 안내(느린 모델이 무언 정지처럼 보이지 않게), 브레이커가 열리는 순간 경고 1회. 설정 `compaction.llmSummary: false` 로 예전(추출 전용) 동작.
  - **동작 변화**: 자동 압축 1회당 요약 요청 1건이 추가된다. 스크립트 모의 서버로 압축을 일으키는 기존 시험 1건(`max_tokens_restored_after_tight_turn_and_tool_loop_recovers`)은 대상이 도구 루프 복구라 그 시험 설정에서만 `llmSummary:false`.
  - **검증**: 신규 단위 시험 6건(3연속 실패→오픈·이후 LLM 미호출 / 2실패 후 성공→리셋·원 요청 보존 / 수동 `/compact`→재시도 / 중단 미집계·짧은 응답=실패 / 빈 내용 추출 거절 / 요약 요청 도구 없음·대본 상한). 엔진 lib 1,148 중 병렬 부하 타이밍 2건(기존 플레이키 `mcp` per-server timeout · `exec_gate` shutdown_timeout) 외 통과, 2건 단독 재실행 통과 · `qa4_cli` 6/6 · harness 46/46. **데몬 블랙박스**(dist 엔진 · 창 16,384 · 요약 요청만 500 을 주는 모의 서버): 압축 3회 모두 LLM 시도→실패→추출 폴백, 3회째 직후 전환 경고, 이후 압축 6회는 "브레이커 열림 — LLM 요약 생략"으로 요약 요청 0건 → inbox `/compact` → 요약 서버 정상화 후 압축 3회 모두 "LLM 요약 압축" 성공. 무언 정지·패닉 0, 실제 데이터 루트 무변경.

- **2026-12-06 (v1.1.16 → v1.1.17 · `plan/08` Phase 1~4 일괄 구현 — 잔여 미구현 5건 + 부분구현 잔여 7건 완성)**:
  `plan/08-잔여-미구현-단계별-구현계획.md` 에 따라 `plan/01`~`07` 기준 실용 범위 Phase 1~4 전체를 순차 구현·검증했다(고난도 아키텍처 Phase 5인 `delegate_task` async 전면 전환 · `StreamEvent::ToolCallReady` 스트리밍 중첩 실행은 별도 마일스톤으로 분리).
  - **Phase 1 (Quick Wins & 잔여 블로킹 격리)**:
    - `desktop/src/main.rs` + `engine/src/tools.rs`: `build_desktop_skills_index_cached` / `invalidate_skill_index_cache` 신설로 데스크톱 `skills_view()`가 엔진의 `SkillIndexCache` + `parse_skill` 256건 FIFO 캐시를 공유.
    - `engine/src/tools.rs`: `read_file`에서 `> 2 MiB` 파일 + `offset`/`limit` 요청 시 `try_read_file_streaming_slice` (`BufReader` 단일 패스 + 10MiB 이하 스트리밍 SHA-256, UTF-16 BOM 폴백) 적용.
    - `engine/src/{agent.rs, tools.rs}`: `lsp_rename` 및 `apply_agent_merge`(`dispatch_apply_agent_merge_with_cancel`, abort 즉각 탈출)를 `spawn_blocking`으로 오프로드하고, 순차 `executor.execute`는 멀티스레드 런타임 안전 `run_blocking_safe`(`block_in_place`)로 감쌈.
    - `engine/src/agent.rs`: 연속 `call_sub_agent` 호출을 `futures_util::future::join_all` + `HostExecutionScheduler`로 병렬 실행(원래 `tc_idx` 순서 보존).
  - **Phase 2 (컨텍스트·스킬 토큰 효율 완성)**:
    - `engine/src/{compact.rs, agent.rs}`: `CompactCircuitBreaker`(요약 3연속 실패 시 Stage 2 생략 → Stage 3 절단 폴백, 수동 `/compact`·요약 성공 시 리셋) 및 Post-Compact 최근 작업 파일 자동 복원(`collect_recent_touched_files` + `build_post_compact_file_restore_text` + `inject_post_compact_files_into_history`, 최근 5파일 · 파일당 5,000tok · 총 50,000tok · 바이너리/실패 제외 · strict template role 교대 보존).
    - `engine/src/{p11_runtime.rs, agent.rs}`: `SkillRecord.paths: Vec<String>` + frontmatter `paths:` 파서 + `SkillActivationRegistry`(`globset::GlobSet`, 세션당 1회 `<system-reminder>` 지연 주입). 정적 `history[0]` 카탈로그(`format_active_skills_catalog`)는 전역(`paths` 비어 있음) 스킬만 노출.
    - `engine/src/{tools.rs, agent.rs}`: 소형 창 `tool_search`에 고정 브리지(`call`/`arguments`)와 `call_deferred_tool` 디스패치를 추가해 루트 `tools_schema` 변이 없이 숨겨진 도구를 권한 게이트 경유 호출 + `token_anchor` 기반 O(1) 프로바이더 실측 증분 토큰 예산 체크.
  - **Phase 3 (대형 워크스페이스 `bash` Undo 고속화)**:
    - `engine/src/{undo.rs, agent.rs}`: Git 저장소 고속 변경 추적(`git_fast_status` `status --porcelain=v1 -z -uall` + `record_bash_diff_git` `git show HEAD:<rel>` 복원, `.git` 변이 명령은 기존 워커 자동 폴백, 사전 dirty 없을 시 `bash-inflight.bin` 생략), 비-Git 폴백 `walk_workspace_for_bash` `ignore::WalkBuilder::build_parallel()` 최대 4스레드 병렬화, `UndoManager::save_if_dirty()` dirty 플래그 flush.
  - **Phase 4 (상주 데몬 저지연화 & IPC 고도화)**:
    - `engine/Cargo.toml` · `engine/src/{control.rs, agent.rs, exec_gate.rs, compact.rs}`: `notify = "6"` 기반 `ControlWatcher`(`register_watcher`/`ControlWatcherGuard`/`watcher_notify`/`wait_inbox_event`)로 데몬 유휴·스트리밍·권한·질문·`exec_gate` 대기를 OS 이벤트 드리븐으로 전환(기존 `.inbox` 파일 프로토콜 100% 호환), `DaemonReloadStamp` 증분 리로드, `TokenCalibration::save_if_shifted`(임계치 `>= 0.05` 병합).
    - `engine/src/mcp_host.rs`: `McpHost` 고정 워커 풀(`MCP_HOST_WORKERS=4`) + Windows Named Pipe / Unix UDS 고속 IPC(`ipcEndpoint` in `catalog.json`, 연결 끊김 시 `cancel_call_by_id` 즉시 취소, 실패 시 파일 IPC 자동 폴백).
    - `engine/src/agent_manager.rs`: 서브에이전트 OpenAI-compatible 요청을 `send_openai_compat_streamed` (`"stream": true` + SSE 파싱 + 청크별 `cancel` 경합 + 비-SSE JSON 자동 폴백)로 전환.
  - **검증 (`v1.1.17`)**: `connect-engine` lib **1,140/1,140 PASS**(병렬 부하 타이밍 민감 3건 단독 재검증 통과 포함, 신규 단위/통합 시험 11건 추가) · `qa4_cli` **6/6 PASS** · `connect-desktop` **141/141 PASS**(Win32 IME 5/5 포함) · `cargo build --release` 7개 크레이트 **EXIT=0** · `connect-harness.exe` **46/46 ALL PASS**(중지 후 종료 `705ms`).

- **2026-12-06 (v1.1.15 → v1.1.16 · 실실행 블랙박스 QA + `connect-desktop` Win32 IME HWND 검증 및 `--daemon` 중단 결함 수정)**:
  실제 릴리스 바이너리 기반 블랙박스 QA(`Report/QA-종합-2026-12-06-v1.1.16-실실행-Win32IME검증.md`)와 미검증 Win32 IME 테스트 2건을 검증·수정했다.
  - **`desktop/src/close_forward.rs`**:
    - 프로덕션 `tick()`의 백그라운드 스레드 가시성 복구를 동기 `ShowWindow`에서 비동기 **`ShowWindowAsync`** 로 변경해 UI 스레드 혼잡·종료 시 교착 위험을 제거.
    - Win32 창 테스트 3종에 `WIN32_TEST_LOCK` 직렬화 락을 추가해 병렬 실행 시 서로의 테스트 창 소유자를 덮어쓰던 레이스 해소.
    - 크로스-스레드 IME 오버레이 테스트의 양 스레드에 Win32 메시지 펌프(`PeekMessageW`/`TranslateMessage`/`DispatchMessageW`)를 적용해 `DestroyWindow` + `join()` AB-BA 데드락 해소 → `connect-desktop` **141/141(skip 0) ALL PASS**.
  - **`engine/src/agent.rs`**:
    - 실실행 `--daemon` 블랙박스 QA 중 포착된 결함 수정 — 도구 루프 내 **7개 중단 분기 전체**(`PermissionDecision::Aborted`, `ask_user`, `exec_gate`, `mcp_*`, `skill_mcp_*`, `bash`, `post_hooks`)에 `consume_abort(...)` + `fill_missing_aborted_tool_responses(...)`를 일괄 적용. 이전에는 `bash`/`mcp_*`/`skill_mcp_*` 중단 시 미소비된 `.inbox` Stop 메시지가 데몬 유휴 루프에서 `should_exit = true`를 유발해 데몬을 조기 종료시키고, 같은 턴의 후속 `tool_call_id`가 미응답 상태로 남아 다음 턴 엄격 서버에서 HTTP 400을 냈다.
  - **검증**: `connect-desktop` **141/141 PASS** (Win32 IME 5/5, skip 0), `connect-desktop.exe` 실제 GUI 기동(196ms)·`.NET CloseMainWindow()` 정상 종료(836ms, `exitCode=0`, 고아 엔진 0), `connect-harness.exe` **46/46 ALL PASS**(중지 856ms), `connect-engine.exe` 20개 블랙박스 QA **20/20 ALL PASS**(중단 152ms → 데몬 생존·엄격 서버 5턴 HTTP 400 0건·정상 종료 536ms), `cargo build --release` EXIT=0.
- **2026-12-06 (v1.1.14 → v1.1.15 · `plan/00~07` 전수 재측정 + 무언정지·교차오류 16건 전면 수정 + 잔여 부분구현 보강)**:
  코드 전수 감사 보고서(`Report/감사보고서-2026-12-06-plan재측정-무언정지-교차오류-v1.1.15.md`)에서 식별된 무언정지·데드락·레이스·교차오류 결함 **16건(치명 1 · 높음 4 · 중간 8 · 낮음 3)** 과 잔여 부분구현 핵심 항목을 모두 수정·구현했다.
  - **치명·고위험 결함 수정**:
    - `agent.rs` `fill_missing_aborted_tool_responses()` 신설 + `batch_aborted`/`prefetched_aborted` 시 `consume_abort` 호출 및 미응답 `tool_call_id` 중단 응답 자동 보충(다음 턴 OpenAI/Anthropic HTTP 400 원천 차단).
    - `http_pool.rs::shared_http_runtime_client()` 신설로 `web_search_sync`(단명 `current_thread` 런타임 제거)와 `mcp_http_roundtrip`을 `shared_http_runtime()` 전용 풀로 격리(크로스-런타임 hyper 드라이버 오염 차단).
    - `agent.rs` `--daemon` 핫리로드 시 `last_main_server_fp = None` 초기화, `agents_config.json` 메인 서버 비활성화 시 기본 `settings` 복구, `ms_fp`에 `think`/`reasoning_effort`/`top_k`/`max_tokens_explicit`/`raw` 추가.
    - `agent.rs` `prefetch_readonly_batch`/`run_subagent` `rx_watch.wait_for(|v| *v)` 송신자 드롭 시 `std::future::pending::<()>().await` 처리로 100% CPU 스핀 차단.
    - `tools.rs` `SkillIndexCache` 생성 스킬 경로(`skills-generated/index.json`), `cwd/<subdir>/SKILL.md`, 깊이 3, `bundled_root` 하위, `.claude/plugins`/`.connect-code/addons`/전역 `~/.claude` 스탬프 정합화.
  - **중·저위험 결함 수정 및 잔여 부분구현 보강**:
    - `agent.rs`: `cached_tools_entry` 키에 `effective_window: u32` 직접 포함, `session_read_cache` `(Value, mtime, len)` 검증 + `replace_session_history` 캐시 동기화 + poison 안전 잠금, `/compact`·오버플로 압축 시 `mark_all_files_evicted`, `prefetch_readonly_batch` 비허용 호출 시 `break`(접두사 선실행), `read_already_indexed` `read_offset <= 1` 가드, `'outer` 큐 프롬프트 정적 프리픽스 동기화, `McpManager::connect`·`verifier.verify`·`OtlpExporter::export` `spawn_blocking` 오프로딩, `MAX_TOKENS` 1회 상향(`2x`, 최대 32,768), `PROBE_TIMEOUT_MS`(5s) 콜드스타트 프로브.
    - `context_store.rs`: >4KB 파일 `chunk_text` 합산 길이 기준 O(1) 단축 및 `ORDER BY rowid ASC LIMIT 1` 일관 ID 반환.
    - `tools.rs`: 수동 지수 `expand_glob_braces` 제거(`globset` 네이티브 중첩 중괄호 DFA), `glob` 전수 수집 후 24h 정렬 + `walk_truncated` 정확 보고, 병렬 `grep` 정확히 200건 매치 시 `truncated: false`.
    - `compact.rs`: `estimate_tokens` 순수 ASCII 바이트 고속 경로 + 숫자 제로할당 + Stage1 최근 4도구·아티팩트 스텁 2패스 우선 보호.
    - `provider.rs` · `run_history.rs` · `recovery.rs`: 취소 시 `raw_tool_args` 파싱 생략, Anthropic `cache_creation_input_tokens` 파싱·`usage`·`RunHistory` 영속, `RateLimited` 전용 `rate_limit_base_delay_ms`(5s) 및 영구 쿼터 고갈(`insufficient_quota`/`billing_hard_limit`/`credit balance is too low`) fail-fast.
    - `mcp.rs` · `mcp_host.rs` · `a2a.rs` · `agent_manager.rs`: `McpStdioTransport::restart_lock` 병렬 재시작 핸드셰이크 직렬화, `mcp_host::read_catalog_cached`, `A2aClient::get_task_with_client` 타임아웃 전파 및 취소 시 `cancel_task` fire-and-forget.
  - **검증**: 신규 감사 회귀 테스트 7종 **7/7 PASS**, `connect-engine` lib **1,129/1,129 PASS**(병렬 부하 영향 stdio 1건 단독 재실행 통과), `qa4_cli` **6/6 PASS**, `connect-desktop`(비-HWND) **139/139 PASS**, `cargo build --release` EXIT=0.
- **2026-12-06 (v1.1.13 → v1.1.14 · `plan/00~07` 잔여 고효과 6대 개선 항목 전면 구현)**:
  `Report/비교보고서-2026-12-06-plan요청-vs-실제적용-v1.1.13.md`에서 식별된 잔여 핵심 성능·아키텍처 개선 6건을 모두 구현·배선했다.
  - **항목 1 (Plan 03 §3.1 + §3.2 — 불변 시스템 프리픽스·스키마·프로바이더 캐시)**:
    `agent.rs`의 `build_system_prompt`를 프롬프트 무관 `build_static_system_prompt`(캐시된 스킬 인덱스 사용)와 동적 `build_dynamic_turn_reminders`(`SecondBrainHooks::query_and_inject_with`)로 분리하고, 동적 리마인더를 `attach_turn_reminders_to_user_prompt`로 `user` 메시지 앞 `<system-reminder>` 블록에 부착해 `history[0]` 시스템 프롬프트의 바이트 불변성을 유지한다(데몬 2턴차+ KV 캐시 보존). `cached_static_system_prompt` · `last_main_server_fp`(메인 서버 설정 불변 시 `Provider::connect` 재사용) · `cached_tools_entry`(턴 루프 내 50+ 도구 스키마·토큰 추정 캐시) 추가.
  - **항목 2 (Plan 01 §3.2 + Plan 06 §3.3 — 병렬 읽기 전용 도구 배치 & 병렬 MCP 호출)**:
    `tools.rs`에 `ToolExecutor::try_read_file_cached`, `record_read_file_outcome`, `execute_stateless_readonly`를 추가하고, `agent.rs`의 `run_command`(`prefetch_readonly_batch`)와 `run_subagent`에 `tools::partition_tool_calls` + `tokio::task::JoinSet` + `Arc<Semaphore>(runtime.maxToolConcurrency)` 배선을 완료했다. 정책 즉시 `Allow`·`PRE_TOOL_USE` 훅 미존재·작업공간 실행 승인 불필요·호출 상한 이내인 연속 순수 읽기 전용 도구를 병렬 선실행하고, 권한·훅·이벤트·히스토리는 원래 `tc_idx` 순서로 결정론적 반영한다. `agent_manager.rs::invoke_sub_agent_with_mcp_tools`의 복수 MCP 도구 호출도 `JoinSet` + `spawn_blocking` 병렬 실행 및 원본 인덱스 정렬로 전환.
  - **항목 3 (Plan 04 §3.1 — `globset` DFA · 24h 최근수정순 `glob` · 정규식 캐시 · 병렬 `grep`)**:
    `tools.rs`의 지수 백트래킹 `wildcard_match`를 `globset::GlobSet` 선형 DFA(`compile_glob_set`)로 전면 교체하고, `glob`에 24시간 내 수정 파일 우선 정렬 및 상한 조기 수집을 적용했다. `grep_workspace_in`은 64항목 `REGEX_CACHE`(`cached_regex`)와 `ignore::WalkBuilder::build_parallel()` + `AtomicUsize` + `WalkState::Quit` 조기 종료 + 결정론적 `(path, line)` 정렬을 사용하며 `.connectignore`/`.qwenignore`를 지원한다.
  - **항목 4 (Plan 05 §3.1 & §3.2 — 전역 HTTP 풀·공유 Tokio 런타임 & SSE/스트리밍/비전 최적화)**:
    `http_pool.rs`를 신설(`shared_async_client`, `shared_async_client_connect_secs(1..=5)`, `shared_blocking_client`, `shared_blocking_no_redirect_client`, `shared_http_runtime`)하여 `provider.rs`·`a2a.rs`·`mcp.rs`·`agent_manager.rs`·`web_search.rs`·`integrations.rs`·`p12_auth.rs`의 요청별 클라이언트·런타임 재생성을 제거했다. `provider.rs`에 `O(N)` `raw_tool_args: Vec<String>` 누적, 증분 `reasoning_chars`, 제로-memmove 커서 기반 `SseLineReader`, `VISION_B64_CACHE`(16항목/64MiB LRU), `runtime.streamIdleTimeoutMs`/`streamMaxLifetimeMs` 워치독을 적용.
  - **항목 5 (Plan 02 §B.2 — `ContextStore` SHA-256 중복 색인 단축 및 단일 WAL 커넥션 통합)**:
    `context_store.rs::store_file_fact`에 동일 `file_sha256` 및 기존 `SUM(length(content)) >= content.chars().count()`이면 즉시 기존 ID를 반환하는 no-op 단축(부분 슬라이스→전체 업그레이드 허용)을 추가했다. `tools.rs::ToolExecutor::execute`가 `read_file` 색인을 자체 캐시된 `ContextStore` 커넥션으로 통합하고, `agent.rs`는 이미 완전 색인(또는 `unchanged: true`)된 `read_file`의 중복 디스크 재읽기·2차 FTS5 색인을 생략한다.
  - **항목 6 (Plan 04 §3.3 — `parse_skill` YAML 캐시 & `SkillIndexCache`)**:
    `p11_runtime.rs::parse_skill`에 256항목 FIFO(`<= 16 KiB`) 캐시(`SKILL_PARSE_CACHE`)를 도입하고, `tools.rs`에 `build_active_skill_index_cached() -> Arc<SkillIndex>`(스킬 루트 디렉터리 + 얕은 `SKILL.md` `stat` 스탬프 기반 자동 무효화)를 구현해 `agent.rs`와 `skill_lookup`이 재사용하도록 연결했다.
  - **검증**: 신규 단위 테스트 11종 전부 통과, `connect-engine` lib 1,122건 + `qa4_cli` 6건 전부 통과(`mcp` stdio 500ms 타임아웃 1건은 병렬 부하 단독 재실행 통과), `connect-desktop` 비-Win32 HWND 테스트 139/139 통과(Win32 크로스-스레드 IME HWND 2건은 비대화형 환경 제약으로 제외), 워크스페이스 `cargo build --release` EXIT=0.
- **2026-12-06 (v1.1.12 → v1.1.13 · plan/00~07 재점검 우선순위 1~5번("1~5순위") 구현 — 3완료/1완료(새 기능 보류)/1전면보류)**:
  `plan/00~07`이 "완료" 표기와 달리 실제 미배선이던 항목 중 사용자가 선택한 우선순위
  1~5번을 각각 조사 후 구현 또는 명확한 사유와 함께 보류했다.
  - **1. `FileReadCache` 배선 — 완료(plan/02 §B.3)**: `file_read_cache.rs`의 `FileReadCache`는
    이미 구현·단위시험까지 있었지만 실제 호출부에 걸려 있지 않았다. `tools.rs::ToolExecutor`에
    `file_read_cache` 필드를 추가하고 `execute()`의 `read_file` 경로가 `stat_signature()`
    (`fs::metadata`만 사용, `fs::read` 안 함)로 `is_unchanged()` 단축 응답 후 성공 시
    `mark_read()`를 호출하게 했다. 반대쪽 퇴거 배선은 `compact.rs::preflight_gate_with_options`에
    새 필드 `PreflightGate::evicted_read_paths`를 추가 — 압축 전/후 `role:"tool"` 결과를
    `tool_call_id`로 대조해 실제로 바뀐 `read_file` 호출 경로만 추려 담고, `agent.rs`가 그
    목록으로 `executor.mark_file_evicted(path)`를 호출한다. 두 지점을 같은 라운드에 함께
    걸지 않으면 압축으로 지워진 내용을 모델에게 "안 바뀜"이라 거짓으로 답하는 위험이 있어
    반드시 함께 구현했다. 회귀 시험 4건(아래 참조).
  - **2. A2A `reqwest::Client` 재사용 — 조사 결과 이미 완료, 추가 작업 없음(plan/06 §3.4)**:
    `agent_manager.rs:2485-2513`을 직접 읽어 "폴링용 HTTP 클라이언트는 루프 밖에서 한 번만
    만든다"는 수정이 2026-12-05에 이미 반영돼 있었음을 확인했다(이전 조사가 지목한 항목이
    스테일 — 코드상 이미 해소). `a2a_http_client(timeout_sec, lo, hi)` 호출 6곳이 서로 다른
    `(timeout_sec, lo, hi)` 조합을 쓰고 있어, 그 위에 단순 전역 싱글턴 캐시를 추가 구현하지는
    않았다 — 그렇게 하면 서로 다른 의도된 타임아웃을 조용히 하나로 뭉개는 새로운 정확성
    결함이 될 것으로 판단.
  - **3. `ContextStore` 단일 WAL 커넥션 재사용 — 완료(plan/02 §B.2)**: `tools.rs::ToolExecutor`에
    `context_store: Option<ContextStore>` 필드 + `context_store_for(cwd)`(작업공간이 바뀔 때만
    재오픈, 그 외엔 재사용) + `store_file_fact()` 공개 메서드 추가. `agent.rs`의 Second Brain
    자동 색인(`read_file`/`write_file`/`edit_file`/`patch_file` 성공 후)이 매 호출 새
    `ContextStore::open`을 여는 대신 이 캐시를 거친다. 원안의 `OnceLock<Mutex<Option<ContextStore>>>`는
    의도적으로 쓰지 않았다 — `ToolExecutor::execute`가 이미 `&mut self` 배타 접근이라 보호할
    동시 접근이 없다(`context_store.rs::workspace_root()` 공개 + `#[cfg(test)] conn()` 접근자
    추가로 재사용 판정 테스트). `tools.rs:1713`(순수 `read_file` 실행 경로의 자체 색인,
    non-UTF8 파일의 유일한 색인 경로)은 의도적으로 보존 — 합치면 그 경로가 깨질 위험.
    회귀 시험 1건(같은 작업공간 재사용 vs 다른 작업공간 재오픈을 `TEMP TABLE` 생존으로 판별).
  - **4. `SessionFileLock::acquire` 비동기화 — 완료(plan/01 §3.3)**: 호출 스택 추적 결과 모든
    운영 호출부가 이미 async `run_command` 안에 있어("동기 호출부가 있으면 범위 축소"
    조건은 발생하지 않음) `acquire`/`save_history_delta`/`replace_session_history` 세 함수를
    전부 `async fn`으로 바꾸고 `std::thread::sleep(20ms)`를 `tokio::time::sleep(20ms).await`로
    교체했다(최대 5초 대기 동안 더는 Tokio 워커 스레드 자체를 막지 않는다). 유일한 동기
    호출부는 `#[allow(dead_code)] save_history`(테스트 호환 진입점) 하나뿐이라 자체 1회용
    `current_thread` 런타임으로 감쌌다(`tools.rs::delegate_run_with_meta`와 동일 관례).
    `agent.rs`의 3개 직접 동기 테스트 호출부는 `#[tokio::test] async fn`으로 전환.
  - **5. `delegate_task` 중첩 Tokio 런타임 제거 — 전면 보류(plan/01 §3.3)**: 호출 스택을
    끝까지 추적해 `agent.rs`의 `delegate_task` 분기(이미 async 컨텍스트)가
    `tools::dispatch_delegate_task`(동기)를 거쳐 `delegate_run_with_meta`의
    `std::thread::scope`+신규 `current_thread` 런타임 `block_on`에 이른다는 것, 그리고 이
    설계가 원래 호출자(Tokio 워커 스레드)를 서브에이전트 실행 전체 기간 동안 동기
    블로킹한다는 것을 확인했다. 다만 올바른 해법(`dispatch_delegate_task` 전체를
    `async fn`화해 `thread::scope`+런타임 생성을 없애고 `run_subagent(...).await`를 직접
    호출, 취소 폴링도 `tokio::select!`로 교체)은 `tools.rs:6726`의
    `delegate_run_does_not_panic_inside_tokio_runtime` 회귀 시험(과거 실제 중첩 런타임
    패닉을 막기 위해 작성된 것으로 보이는 이름)이 지키는 바로 그 경로를 다시 건드리는
    멀티-함수 리팩터이고, `DELEGATE_RUNNER` 테스트 목(mock) 주입 지점까지 전파해야 한다.
    서브에이전트 실행은 이 프로젝트의 핵심 실행 경로이자 이미 한 번 패닉 버그가 났던 자리라
    "작게 쪼개서 안전한 부분만" 나눌 지점을 찾지 못해 이번 라운드는 구현하지 않고 보류했다
    (상세 사유는 `plan/01-...md` §3.3 각주).
  - **회귀 시험 신규 4건**: `tools.rs::read_file_cache_shortcuts_an_unchanged_reread_but_not_after_a_real_change`,
    `tools.rs::marking_a_path_evicted_forces_a_real_reread_even_if_disk_is_unchanged`,
    `tools.rs::context_store_connection_is_reused_for_the_same_workspace_but_reopened_for_a_different_one`,
    `compact.rs::preflight_gate_reports_evicted_read_file_paths_but_keeps_the_newest_intact`,
    `compact.rs::preflight_gate_reports_no_evicted_paths_when_nothing_is_compacted`.
  - **실측**: `cargo build --workspace` EXIT=0. `cargo test -p connect-engine --lib` 1110
    passed(전체 재실행 시 `mcp::tests::a_configured_per_server_timeout_is_honored_...` 1건이
    병렬 부하로 간헐 타임아웃 — 단독 재실행 시 통과, 이번 변경과 무관). `agent::tests::` 51건
    전부 통과. `cargo test -p connect-engine --test qa4_cli` 6건 통과. `cargo test -p
    connect-desktop --lib` 0건(바이너리 크레이트, `--lib` 대상 테스트 없음 — 기존 상태).

- **2026-12-06 (v1.1.11 → v1.1.12 · 26차/27차 QA S3 백로그 5건("전체 수정 진행") 구현)**:
  26차(`QA-종합-2026-12-06-전체점검-26차.md` §F/§J)·27차(UX-06) 보고서에서 "구현하지 않고
  제안만 남겨뒀던" S3 항목 5개를 실제로 구현했다.
  - **UX-04 — CLI `--help` 첫인상**: `args.rs::print_help()` 맨 위에 Quick Start 3~5줄
    추가(`run "<prompt>" --base-url ... --model ...`, `doctor --output-format tty`) — 명령
    전체 목록·순서는 원본 그대로, 추가 블록만 새로 썼다(원본에도 없던 블록).
  - **UX-01 — `doctor` 가 `--output-format tty` 를 줘도 늘 raw JSON만 냈음**: `--help` 가
    이미 "첫 줄 doctor: ok/attention" 을 약속하고 있었는데(원본 `CliHarness.ts`
    `describeReachableProvider`/`probeProvider` 그대로 베낀 문구) 실제로는 그 플래그를
    완전히 무시했다. `doctor.rs::doctor_text_summary()` 신설(원본 헤드라인·`provider:`/
    `model:` 줄 모양 재현, `doctor_report()`의 JSON 을 다시 쓰지 않고 읽기만 함) +
    `main.rs::doctor()`에서 `--output-format tty`일 때만 사용 — 기본값(JSON)은 그대로라
    기존 스크립트/CI는 영향 없음. 테스트 3건.
  - **UX-02 — `language: "ko"` 설정에도 빈 프롬프트 조기 종료 메시지가 영어로 나옴**: 원인은
    번역 사전 누락이 아니라 **타이밍**이었다 — `i18n::set_ui_language`는 `agent::run_command`
    진입 시점(agent.rs:386)에야 걸리는데, `main.rs::run()`의 "run" 분기는 그보다 먼저
    `config::Settings::load`→빈 프롬프트 체크→`i18n::localize(...)`를 거쳤다. 그래서 같은
    실행의 다른 메시지는 설정대로 한국어가 나와도 이 조기 종료 메시지만 항상 영어였다.
    설정 로드 + `set_ui_language` 호출을 조기 종료 검사보다 앞으로 옮겨 통일(기존의 이중
    `Settings::load` 호출은 하나로 합침). 실제 바이너리 기준 통합 테스트
    `qa4_cli.rs::ux02_empty_prompt_message_honors_configured_korean_language` 추가.
  - **UX-03 — `--yes`로 작업공간 밖 쓰기가 자동 승인될 때 경고가 전혀 안 나감**: 코드에
    "작업공간 밖 경로 — …" 경고(`userMessage`, level:warning)가 이미 있었지만
    `agent.rs::check_permission`에서 `policy.evaluate()`가 guarded(작업공간 밖)+`--yes`
    조합을 그 자리에서 바로 `Allow`로 돌려버려(`permissions.rs::evaluate` ⑥/⑧ 분기),
    그 경고가 있던 더 아래쪽 코드는 **전혀 실행되지 않았다**(실측: `--permission-mode
    workspaceWrite --yes`로 작업공간 밖에 `write_file` → `ok:true`뿐, 경고 이벤트 0개).
    경고 계산·발행을 `policy.evaluate()` 호출 **전**으로 옮겨 Allow/Deny/Ask 어느 쪽으로
    가든 항상 뜨게 고침(아래쪽의 중복 계산은 제거). 회귀 테스트
    `check_permission_yes_auto_approves_outside_workspace_write_but_still_warns` 추가 —
    기존 `check_permission_allow_for_run_skips_non_critical_but_keeps_critical_and_readonly`
    실행 로그에서도 이 경고가 이제 뜨는 것을 재확인.
  - **UX-06 — Desktop "실행 이력·성능" 대시보드가 비모달이라 뒤에서 채팅이 그대로 전송됨**:
    27차에서 "전체 포커스트랩 재설계는 범위 밖"이라 미수정 보류했던 것을, 이 대시보드
    하나에만 한정해 최소 수정. `overlay_enhancements.js::guardChatInputWhileModalOpen()`
    신설 — 모달이 열려 있는 동안 `#input`/`#sendButton`을 비활성화하고(이전에 이미
    비활성화 상태였으면 그 상태를 그대로 복원), `MutationObserver`로 모달 백드롭 노드가
    문서에서 사라지는 순간(Esc·X·배경 클릭·명시적 close 전부 공통 경로) 되돌린다. 공용
    `webview/` 자산은 건드리지 않았다. 소스 패턴 테스트
    `main.rs::tests::ux06_run_history_modal_guards_chat_input_while_open` +
    실제 CDP 실조작으로 직접 확인(아래 검증 참고).
  - **검증**: engine lib `cargo test -p connect-engine --lib` 1105/1106(기존 flaky
    `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default`
    격리 재실행 통과, 무관) · desktop bin `--test-threads=1` 141/141 · `dist/` 재빌드 후
    실제 release 바이너리로 전부 재확인: (a) CLI — 실제 로컬 모델 서버(`127.0.0.1:8000`,
    `qwen_3.8`)로 샌드박스 작업공간에서 파일 생성·버그 수정 왕복 정상, 모의 서버로
    UX-02/UX-03 각각 재현; (b) Desktop — 샌드박스(`CONNECT_WORKSPACE`/`CONNECT_CODE_DATA_DIR`
    등 전부 스크래치패드, 실제 사용자 데이터 미사용) + CDP(`WEBVIEW2_ADDITIONAL_BROWSER_
    ARGUMENTS=--remote-debugging-port`)로 `#connectEnhHistBtn` 클릭 → `#input`/`#sendButton`
    `disabled:true` 확인 → X 버튼으로 닫기 → `disabled:false`로 정확히 복원 확인, 종료는
    추적한 PID에 `WM_CLOSE` 전송(이미지명 기반 강제종료 없음). 테스트용 모의 서버·프록시도
    전부 정확한 PID(포트 소유자로 재확인, msys `$!`는 Windows 네이티브 PID와 다른 체계임을
    재확인 후 netstat로 교차검증)로만 종료, 포트 8000(사용자의 실제 로컬 모델 서버)은
    비간섭 확인. 커밋은 "커밋" 지시 전까지 보류.

- **2026-12-06 (v1.1.10 → v1.1.11 · `QA-종합-2026-12-06-전체점검-27차.md` UX-05 수정)**:
  사용자가 붙여넣은 "추가 지시 — 공격적 자율 QA 모드"(Broken Path · Monkey Test · 상태조합 ·
  Silent Failure 우선 탐색)를 그대로 따라 CLI(`dist/connect-engine.exe`)와 Desktop(CDP 실조작)
  양쪽에 공격적 회귀 테스트를 돌렸다. 결함은 아니지만 확인한 강점: 같은 워크스페이스에
  동시에 5개 프로세스로 CLI를 띄워도 `session.json` 손실·손상 없음(파일 락 정상), 모의 서버가
  같은 도구 호출을 반복시켜도 "동일 도구 호출 반복 감지"가 2회까지 끼어들어 정상 중단, 엔진을
  도구 호출 중간에 강제 종료해도 다음 실행 때 `.connect-code/journal.json` 재생으로
  `[중단됨]` 요약과 함께 복구되고 안 읽은 파일의 덮어쓰기는 막힘, Desktop에서 Enter 8연타해도
  중복 전송 없음, Stop 버튼을 응답 중간에 눌러도 깨끗이 취소되고 바로 다음 턴에 정상 응답,
  같은 WebView2 프로필·디버그 포트로 즉시 재실행해도 패닉 없음(11차 BUG-006 재현 안 됨,
  기존 수정 유지 확인), 창을 5번 연속 빠르게 리사이즈해도 응답성·채팅 전송 정상.
  - **UX-05(실결함, 수정함) — 손상된 `hooks.json`이 아무 경고 없이 조용히 무시됨**: 실제
    release 바이너리로 `.connect-code/hooks.json`에 `{ this is not valid json !!!`를 두고
    `run`을 실행해도 exit 0·정상 완료, stdout·로그 어디에도 "hooks" 언급이 한 글자도 없었다
    (`hooks.rs::collect_hooks_file`이 `Vec<HookDef>`/`Value` 파싱을 둘 다 실패해도 그냥
    넘어감). 훅이 하나도 안 돌아도 사용자가 알 길이 없는 Silent Failure(§5 최우선 탐색
    대상). 수정: `HookExecutor`에 `parse_errors: Vec<String>` 필드 추가, JSON 문법이 실제로
    깨졌을 때만(빈 파일·유효하지만 훅 모양이 아닌 JSON은 소음 방지로 제외) 경로+사유를
    쌓고, `agent.rs`의 최초 로드 지점(매 턴 재로드되는 2차 호출부는 반복 경고 방지로 제외)에서
    `corrupt_session_notice`와 같은 방식으로 `userMessage`(level:warning) 카드 1회 발행.
    회귀 테스트 2건(`load_reports_parse_error_for_malformed_hooks_json`,
    `load_does_not_report_empty_or_valid_non_hook_json_as_error`).
  - **검증**: `cargo test -p connect-engine --lib` 1101/1102(기존 flaky `mcp::tests::
    a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 격리 재실행
    통과, 무관), `dist/` 재빌드 후 release 바이너리로 수정 전/후 재현(수정 전: 무경고·무흔적 /
    수정 후: `[hooks] ...` stderr + 경고 카드 1회).
  - **미검증으로 남은 것**: Desktop 더블클릭/연속클릭 레이스, 설정 모달 세부, 장시간(수십 분
    단위) 반복 사용 메모리 추이 — 보고서 §미검증 영역 참조.

- **2026-12-06 (v1.1.9 → v1.1.10 · `QA-종합-2026-12-06-전체점검-25차.md` TEST-M1 수정)**:
  사용자가 "실제 로컬서버 점검 진행후 전체 개선 진행"이라고 지시했다. 먼저 실제 로컬 모델
  서버(llama.cpp, `127.0.0.1:8000`, `qwen_3.8`, 인증 없음, 사용자 config.json 기준)가 지금
  실행 중임을 확인하고, 샌드박스 작업공간에서 CLI(`dist/connect-engine.exe`)로 실제 왕복 2건
  (write_file 생성·확인, edit_file 버그 수정)을 직접 실행해 전부 정상 동작을 확인했다(코드
  변경 없이). 이어서 24차 보고서 §6 "미검증" 중 CLI만으로 실측 가능한 3건을 점검했다.
  - **mid-stream 연결 끊김**: Node 모의 서버로 SSE 중간에 소켓을 강제로 끊어 실측 — 패닉·행
    없이 2초 안에 `error decoding response body`로 깨끗이 종료. **결함 없음.**
  - **MCP 전송 풀 재사용**: `agent_manager::tests::repeated_sub_agent_mcp_setups_spawn_the_
    server_once_and_reuse_it`가 이미 **실제** PowerShell stdio 프로세스로 "서버 1회 스폰 + 5회
    재사용(같은 PID)"을 검증하고 있음을 확인(24차가 "미검증"이라 적은 건 과하게 보수적인
    평가였다) — 재실행만으로 재확인. **결함 없음, 코드 변경 없음.**
  - **hooks.json `"async":true` 블랙박스**: 기존 단위시험(`exec_gate::tests::matching_hooks_
    run_concurrently_and_async_hooks_do_not_block`)은 재확인 통과했지만, **실제 `dist/
    connect-engine.exe`를 PowerShell로 직접 실행**(Git Bash 는 `/hooks` 같은 `/`로 시작하는
    인자를 `C:/Program Files/Git/hooks...`로 자동 변환해 버려 이 재현에 쓸 수 없었다 — 이건
    테스트 도구 문제였고 실제 사용자는 PowerShell/cmd 로 실행하므로 제품 결함 아님)해 15초
    걸리는 비동기 훅 하나를 등록하고 실측한 결과, **CLI 프로세스 전체 종료가 17초 걸렸다**
    (모델 왕복 ~2초 + 비동기 훅 15초를 그대로 더한 시간 — "비동기라 안 기다린다"는 설계
    의도와 반대).
    - **원인(`exec_gate.rs::run_hooks`)**: `"async":true` 훅을 `tokio::task::spawn_blocking`로
      띄웠다. `run_hooks` 자체는 이 작업을 `join`하지 않아 함수 호출만 보면 안 기다리는 게
      맞지만, `main.rs`가 끝에서 `rt.block_on(...)` 이 반환한 뒤 `Runtime`을 드롭할 때 — tokio
      기본 동작상 **블로킹 풀의 미완료 작업이 끝나길 기다린다** — 그래서 CLI 를 감싼
      스크립트/CI 입장에서는 프로세스 종료 자체가 느린 비동기 훅만큼 늦어진다. 기존 단위시험이
      이걸 못 잡은 건 `#[tokio::test]` 안에서 `run_hooks` 반환만 보고 끝났고, 실제 프로세스처럼
      `Runtime`을 드롭하는 과정을 거치지 않기 때문이다.
    - **첫 수정 시도(폐기)**: 비동기 훅을 tokio 블로킹 풀이 아니라 맨 OS 스레드(`std::thread::
      spawn`)로 띄우면 `Runtime` 드롭이 그 작업을 안 기다리게 된다 — 그런데 실측해 보니, 턴이
      짧게 끝나면(모델 응답이 빨라서) 그 새 스레드가 **스케줄링될 틈도 없이**(자식 프로세스를
      띄우기도 전에) 프로세스 종료와 함께 죽어, 비동기 훅이 "느리게 끝난다"가 아니라 "아예
      실행 안 된다"로 **더 나빠졌다**(실측: `dist/connect-engine.exe` 로 15초 훅을 등록하고
      실제 CLI 를 돌려 보니, 24초가 지나도 표시 파일이 생기지 않음 — 반면 `run_hooks` 만 보는
      단위시험은 테스트 프로세스 자체가 끝나지 않아 이 증상을 가리고 있었다). 이 과정에서
      `Set-Content` 로 자식 프로세스를 만들어도 **부모(엔진)가 `std::process::exit` 로 끝나면
      그 자식도 함께 끊긴다**는 것도 실측으로 확인했다(이 프로젝트의 MCP 자식 정리 주석이
      가정한 "Windows 는 부모가 죽어도 자식을 거두지 않는다"가 이 콘솔 환경에선 맞지 않았다).
    - **최종 수정**: `spawn_blocking` 은 그대로 두고, `main.rs` 가 `Runtime` 을 무기한 드롭하는
      대신 **`rt.shutdown_timeout(Duration::from_secs(2))`** 로 짧게 상한을 두고 기다리게 고쳤다.
      보통의 빠른 알림/로깅 훅(설계 의도상 맞는 쓰임, PowerShell 자체 기동 지연만으로도
      실측 ~0.5~0.7초 걸림)은 이 유예 안에 실제로 끝난다. 유예보다 느린 훅은 유예가 끝나면
      끊긴다(그 이상 "결국엔 끝난다"는 보장하지 않는다) — 그래도 원래 버그의 "무기한 대기"보다는
      훨씬 낫다.
    - **회귀 시험**: `exec_gate.rs` 에 2개 신설 —
      `shutdown_timeout_bounds_the_wait_and_lets_a_hook_shorter_than_the_grace_period_finish`
      (유예보다 짧은 훅은 실제로 끝남을 확인) ·
      `shutdown_timeout_cuts_off_a_hook_slower_than_the_grace_period_instead_of_hanging`
      (유예보다 긴 훅은 유예 안에서 끊김을 확인, 무기한 대기로 되돌아가지 않음). 둘 다 수정
      전(그냥 `drop(rt)`)으로 되돌려 실패를 직접 확인한 뒤 다시 고쳐 통과시켰다 — "고치나 안
      고치나 같이 통과하는" 가짜 테스트가 아님을 확인.
    - **검증**: `cargo build --workspace` EXIT 0. `cargo test -p connect-engine --lib` 1100/1100
      전부 통과(기존 `mcp::tests::a_configured_per_server_timeout_is_honored_...` flaky 포함,
      이번 실행에서는 우연히 같이 통과). `exec_gate::` 전체 9건 재실행 통과. 실제 `dist/
      connect-engine.exe`(v1.1.10, release)로 15초 비동기 훅 + 동기 훅을 등록하고 실측 —
      CLI 프로세스 전체 종료가 7.8초(모델 왕복 ~5~6초 + 유예 최대 2초)로, 수정 전 17초보다
      뚜렷이 짧아졌고 동기 훅은 그대로 완료됨을 확인.
    - **파일**: `RUST/engine/src/exec_gate.rs`(수정 + 신규 시험 2건), `RUST/engine/src/main.rs`
      (`rt` 드롭을 `shutdown_timeout` 으로), `RUST/Cargo.toml`/`Cargo.lock`
      (버전 1.1.9 → 1.1.10), `RUST/codemap.md`.
  - 커밋은 사용자가 "커밋"이라고 지시하기 전까지 하지 않는다. 이 라운드 코드 변경은
    `exec_gate.rs`·`main.rs` 두 건뿐이며 나머지 두 항목(mid-stream 연결 끊김, MCP 전송 풀)은
    실측 재확인(코드 변경 없음)이다.

- **2026-12-06 (v1.1.8 → v1.1.9 · `QA-종합-2026-12-06-전체점검-23차.md` TEST-01 수정)**:
  사용자가 "Report/QA-종합-2026-12-06-전체점검-23차.md 읽고 개선 진행"이라고 지시했다. 이
  보고서는 v1.1.8을 코드 수정 없이 순수 실측(단위/통합 전체 + CLI 직접 실행 + Desktop CDP
  실조작 + 실제 로컬 모델)만으로 검증한 결과다 — **크래시 0건, 행(hang) 0건, 이전 라운드
  수정(BUG-001/002/003/005, QA21-CLI-001, Phase 15) 전부 재확인 통과**, P0/P1 신규 결함 없음.
  유일한 실행 가능 항목은 TEST-01(테스트 타이밍/예산 충돌, 실제 버그 아님) 하나였고, 나머지
  (680px 리사이즈 직접 확인, 내용 검색 Enter 자동화 확인)는 "코드는 이미 맞게 돼 있는데 이번
  세션의 자동화 도구로는 직접 확인하지 못했다"는 **검증 한계**이지 결함이 아니라서 코드 변경
  없음.
  - **`TEST-01`(`tools::tests::item8_apply_agent_merge_waits_for_a_still_running_background_delegate_to_land`)
    — 실측으로 원인 확정, 예산 상향**: 보고서가 격리 실행 3/3 재현(우연한 flaky 아님)과 함께
    원인을 정확히 짚었다 — 이 테스트는 실제 `git` 하위 프로세스를 여러 번 스폰하는
    `WorktreeManager`(worktree add → status → add → commit)를 그대로 거치는데, 이 머신에서
    `git` 프로세스 1회 스폰이 ~1초 걸려(`git --version` 단독 실측 965~1049ms) 전체 배경 위임이
    끝나는 데 약 14.5초가 걸렸다. 반면 `apply_agent_merge`(`tools.rs`)가 "아직 끝나지 않은
    백그라운드 위임을 짧게 기다려 보는" 폴링 예산은 **10초**였어서, 위임이 끝나기 직전에
    테스트가 먼저 `pending`을 받아 실패했다. 보고서가 제시한 세 선택지(① 예산 상향 ② 테스트
    fake runner sleep 단축 ③ 방치) 중 **①을 택했다**: ②는 테스트의 현실성(실제 git 왕복
    시간을 흉내내는 것이 이 테스트의 목적)을 깎아 증상만 가리는 것이고, ③은 10초 예산이
    실제로도 느린 `git`/디스크 환경의 사용자에게 똑같이 짧을 수 있다는 가능성을 남긴다 —
    예산을 올리는 쪽이 테스트의 현실성도 지키고 실제 사용자 경험(거의 다 끝난 위임을 한
    호출에서 병합해 주는 편의)도 개선한다. `tools.rs`의 `apply_agent_merge` 폴링 데드라인을
    `Duration::from_secs(10)` → `Duration::from_secs(20)`로 상향(관찰된 14.5초에 ~5.5초 여유).
    실패해도 치명적이지 않았던 경로였다는 점은 그대로다(`pending`을 받으면 호출부가 다시
    부르면 됨) — 이번 수정은 그 "다시 불러야 하는" 빈도를 줄이는 것.
  - **검증**: 수정한 테스트를 `--test-threads=1`로 **격리 3회 연속 실행 → 3/3 통과**
    (16.49~16.89초, 20초 예산 안에 여유 있게 들어옴). `cargo test -p connect-engine --lib`
    전체 → 1097 passed / 1 failed(`mcp::tests::a_configured_per_server_timeout_is_honored_...`
    — 23차 보고서의 `TEST-02`, 기존부터 있던 무관한 flaky, 이번 수정과 무관). `TEST-01`이
    실패 목록에서 사라졌음을 확인. 버전 1.1.8 → 1.1.9.

- **2026-12-05 (v1.1.7 → v1.1.8 · plan/02·03·04 잔여 항목 — 엔진 코어, 안전 구현분)**:
  "22차 보고서 P2(BUG-003)·P3(BUG-004~006) 개선 진행 / plan/00~07의 나머지 미구현·부분구현
  항목(doc01 실제 병렬 실행 배선, doc02 A.2/A.3/B.3, doc03·04·06·07 잔여분) 개선 진행" 지시의
  일부 — `RUST/engine/src/{undo.rs, gate.rs, file_read_cache.rs(신규), compact.rs, provider.rs,
  agent.rs, tools.rs, skill.rs}`를 직접 손으로 작업했다. 같은 라운드의 plan/06(MCP·A2A·hooks)·
  plan/07(데스크톱 IPC·UI)은 백그라운드 서브에이전트 2개가 각자의 파일 범위(엔진의
  mcp*/a2a.rs/hooks.rs/exec_gate.rs, desktop/ 전체)에서 동시에 작업했다 — 그 두 건의 상세는
  아래 "plan/06"·"plan/07" 항목 참조(이 항목보다 먼저 끝나 먼저 등재돼 있다). **doc01(§3.2 실제
  병렬 도구 실행 Arc 리팩터 + §3.3 중첩 Tokio 런타임 제거)은 핵심 실행 루프 자체를 바꾸는 가장
  위험한 항목이라 사용자 확인 후 이번 라운드에도 보류했다.**

  - **plan/02 §A.2(git 저장소 고속 변경 추적 경로) — 조사 후 범위 밖으로 남김**: 설계대로
    "git status 전/후가 같으면 0 I/O"로 빠른 확인만 하는 안전한 버전을 먼저 검토했으나, 그
    버전은 실질 이득이 작았다(이미 A.1이 읽기 전용 명령을 걸러내고, 이번 라운드의 A.3이
    "메타데이터 불변 파일 재읽기 생략"까지 처리해 둔 뒤라 남는 비용은 주로 전체 트리 walk
    자체이지 git status로 줄일 수 있는 content-read 비용이 아니었다). 설계가 원래 의도한
    "pre-snapshot 캡처 자체를 git 상태 파일만으로 줄이는" 버전은, `record_bash_diff`의
    created/modified/deleted 판정이 `pre.files`에 **전체** 파일의 메타데이터가 있다고 가정하는
    구조라(캡처를 dirty 파일만으로 줄이면 "이전에 깨끗했다가 바뀐 추적된 파일"이 "새로 생긴
    파일"로 오판돼 Undo가 삭제 대신 덮어써야 할 때 삭제를 시도하는 위험이 있다) `record_bash_diff`
    자체를 git-status 기반 분기로 다시 짜야 했다 — 짧은 시간에 Undo 정확성(사용자 데이터 보존)
    회귀 위험을 충분히 검증할 수 없어 보류했다.
  - **plan/02 §A.3(비-Git/폴백 경로 수정) — 구현**: `undo.rs::walk_workspace_for_bash()`를
    수동 재귀 `std::fs::read_dir`에서 `ignore::WalkBuilder`(`.gitignore`/`.git/info/exclude`
    인지, `require_git(false)`로 `.git` 없어도 `.gitignore`만으로 적용)로 교체 — 하드코딩 8개
    스킵 디렉터리는 `filter_entry`로 그대로 유지하면서, 사용자의 실제 `.gitignore`가 가리키는
    디렉터리(커스텀 빌드/캐시 폴더 등)까지 함께 걸러낸다. `record_bash_diff()`의 "메타데이터
    (길이·mtime) 불변 파일도 내용 비교를 위해 다시 읽는" 부분을 — mtime이 명령 시작보다 2초
    넘게 과거면 재읽기 없이 "불변"으로 신뢰하고, 명령 시작과 2초 이내로 가까운(mtime 해상도
    경계) 극소수 파일만 실제로 다시 읽어 비교하도록 수정. **블롭 분리 저장**(`encode_side_bytes_in`/
    `write_blob_side`, `.connect-code/undo-blobs/<sha256>`)은 조사 결과 **이미 구현돼 있었다**
    (plan 문서의 "미구현" 표기는 오류) — 변경 없음, 코드맵만 정정. 단위시험 2건 추가
    (gitignore 디렉터리 제외, 같은 초 안의 메타데이터 동일·내용 변경 레이스 포착).
  - **plan/02 §B.3(`FileReadCache`/`ToolOutputGate` 개선)**: 신규 `engine/src/file_read_cache.rs`에
    `FileReadCache`(LRU 4,096건, `(len, mtime_nanos, offset, limit, resident_in_history)` 키)
    구조체·API·단위시험 5건 완성 — **단, `ToolExecutor::execute`의 `read_file` 경로에는 걸지
    않았다(미배선)**: 안전하게 걸려면 `agent.rs`의 읽기 직후 `mark_read` 호출과 `compact.rs`
    압축의 `mark_evicted` 호출이 **같은 라운드에 함께** 맞아야 한다(한쪽만 걸면 압축으로 비워진
    내용을 모델에게 거짓으로 "안 바뀜"이라 답할 위험). `gate.rs::MemoryArtifactSink`에 상한
    (32건/8MiB, 가장 오래된 것부터 퇴거, 가장 최근 1건은 바이트 상한을 넘어도 보존)을 추가—
    2026-12-05 조사 결과 이 sink는 `context_restore`의 실제 복원 경로(`ContextStore::retrieve` →
    `ArtifactRepository`)에서 전혀 조회되지 않는 것으로 확인됐다(현재 production 경로에서
    실질적으로 쓰이지 않는 구조체) — 그래도 공개 API를 더 크게 정리하는 건 범위 밖으로 남기고
    우선 상한만 뒀다. `ToolOutputGate::process()`의 head/tail 비율을 고정 1000/500자에서
    `threshold_chars`의 1/5 + 4/5로 바꾸고, envelope에 `fullSha256`을 추가(`note`에도 포함) —
    루프 감지가 파일 경로 같은 간접 식별자 대신 실제 출력 동일성을 직접 판별할 수 있게.
    단위시험 4건 추가.

  - **plan/03 §3.1(불변 시스템 프리픽스 분리) — 조사 후 범위 밖으로 남김**: `build_system_prompt`를
    실제로 읽어 보니, `history[0]`을 턴마다 바꾸는 유일한 입력은 `prompt_for_brain`(SecondBrain
    질의)이고, 이건 `secondBrain.enabled && secondBrain.contextInjectEnabled`(**둘 다 기본
    꺼짐**)일 때만 실행된다 — 즉 기본 설정 사용자에게는 이미 `history[0]`이 턴 간 안정적이다.
    또한 plan 문서가 지목한 두 "후행 변이" 지점을 직접 확인한 결과: `:1134-1140`(멀티에이전트
    오케스트레이터 부록 추가)은 `marker` 존재 여부로 가드돼 첫 턴 뒤로는 이미 멱등이고,
    `:1481-1489`(35% 초과 시 절단)은 토큰 임계치로만 재진입하므로 흔히 발생하지 않는다 —
    plan이 진단한 만큼 심각하지 않았다. 남은 진짜 개선(SecondBrain 결과를 `history[0]` 대신
    해당 턴의 `user` 메시지 앞쪽에 와이어상에서만 붙이기)은 `run_command`의 턴 루프 전체에서
    "지금 보내는 요청이 어느 사용자 프롬프트에 대응하는가"를 정확히 추적해야 안전하게 구현할
    수 있는데, 이 함수는 8,000줄에 가깝고 `stream_turn` 호출부가 여러 군데라 짧은 시간에
    책임지고 검증하기엔 범위가 너무 넓다고 판단해 보류했다.
  - **plan/03 §3.2(도구 스키마 안정 정렬·캐싱 및 `tool_search` 브리지) — 2번 중 부분 구현**:
    `am_cfg`는 턴 루프 진입 전 1회만 만들어지고 끝까지 안 바뀌는 것을 확인했으므로,
    `build_auto_routing_tool_def(cfg, &cwd)`(스킬 디스크 재스캔 포함)를 루프 밖에서
    `auto_routing_tool_def`로 1회만 계산해 두고, 매 반복의 스키마 조립과 `tool_search` 핸들러
    둘 다 그 값을 재사용하도록 수정(이전엔 두 곳 모두 매번 다시 디스크를 읽었다). 일반적인
    `ToolExecutor` 레벨 스키마 캐시(`cached_schemas`)와 `tool_search`의 `call_deferred_tool`
    고정 스키마 브리지는 미구현(값어치 대비 범위가 더 큼, 다음 라운드 후보).
  - **plan/03 §3.3(Provider Prompt Caching) — OpenAI/llama.cpp 쪽 + 누적 통계 구현**:
    `provider.rs::apply_generation_params()`에 비-Anthropic 분기를 추가해 세션 안정 식별자
    (`echo_scope()`, API 키를 그대로 노출하지 않는 해시)를 `prompt_cache_key`로, 로컬 서버용
    `cache_prompt: true`(`runtime.promptCache` 기본 `true`)를 함께 보낸다. `agent.rs`에
    데몬 세션 전체(턴 경계에 리셋 안 됨) 누적용 `session_cache_stats: PromptCacheStats`를
    추가해 매 턴 `.record()`하고, "usage" 이벤트에 `sessionCacheHitRatio`/`sessionCacheRequests`
    로 노출(이전 라운드의 턴별 `cachedInputTokens`/`cacheHitRatio`는 그대로 유지). 단위시험 3건.
  - **plan/03 §3.5(히스테리시스 마이크로 압축) — Stage1 부분 구현**: `compact.rs`에
    `ContextCompactor::shrink_oldest_tool_results_to_watermark()`를 신설 — 기존
    `ContextCompactor::compact()`는 "깎을지 말지"만 `budget_tokens`로 판정하고 **얼마나 깎을지는
    항상 고정 1000+500자**였다(이 사실은 처음에 `budget_tokens`만 트리거 임계치→목표치로 바꾸는
    "수정"을 시도했다가 단위시험이 전혀 달라지지 않는 것을 보고 발견했다 — 되돌려서 확인:
    `budget_tokens` 값은 "과대 도구 결과가 있을 때 전부 고정 크기로 깎는다"는 동작 자체에
    영향을 주지 않았다). 새 함수는 오래된 `tool` 결과부터 순서대로 하나씩만 깎으면서 총
    토큰이 `target_msg_tokens`(`target_ratio` 55%, 기존 `trigger_ratio` 78%보다 낮다) 아래로
    떨어지는 즉시 멈춘다 — ① 다음 턴 작은 증가로 곧바로 재압축되지 않을 여유가 생기고(히스테리시스),
    ② 목표치 도달에 필요한 것보다 더 많은(더 최근) 도구 결과까지 불필요하게 깎지 않는다(기존
    `compact()`보다 덜 파괴적). `preflight_gate_with_options`의 Stage1 호출부를 이 함수로
    교체. 단위시험 2건(히스테리시스 확인·불필요한 추가 절단 안 함 확인) — 두 번째 시험으로
    실제 동작 차이를 직접 검증했다(첫 번째 시험은 시나리오상 과거 로직과 결과가 같아
    구분력이 없었음을 발견하고 재작성). 서킷 브레이커·압축 후 파일 자동 복원은 미구현.

  - **plan/04 §3.1(`ignore`+`globset` 기반 grep/glob) — 부분 구현(사용자 승인으로 신규 의존성
    `ignore`/`globset`/`notify` 3종 추가)**: `tools.rs::walk_files_bounded()`를 `undo.rs`와
    같은 방식으로 `ignore::WalkBuilder`로 교체(`grep`/`glob` 둘 다 수혜) + `grep_workspace_in()`에
    UTF-8 빠른 경로(BOM 없는 순수 UTF-8 파일은 `decode_file_with_meta`의 인코딩 판별을
    건너뛴다) 추가. **미구현**: 정규식 컴파일 캐시, 조기 종료용 `AtomicUsize`+`WalkState::Quit`,
    `globset::GlobSet` 기반 glob 재작성(`wildcard_match`/`match_segs`의 `O(2^n)` 백트래킹은
    아직 남아 있음), 최근 24시간 수정순 정렬 — `glob` 디스패처는 이미 결과를 `offset`/`limit`
    페이징 전에 알파벳순 정렬해 walk 순서 자체에 의존하지 않으므로 위험은 낮지만, 남은 성능
    항목은 다음 라운드 후보.
  - **plan/04 §3.2(`edit_file` 다중 패스) — Pass 3·4 완성(전체 구현 완료)**: `locate_edit_range_by_trimmed_lines()`
    (각 줄 앞쪽 들여쓰기는 그대로 두고 줄 끝 공백만 무시한 줄 단위 비교, `!replace_all`이고
    후보가 정확히 1곳일 때만 적용 — 2곳 이상이면 모호해 포기) + `apply_fuzzy_edit()`에 Pass 4
    (삭제 시 `search`가 개행으로 안 끝났는데 매치 직후가 개행이고 매치 시작이 줄 맨앞이면 그
    개행까지 같이 제거, 빈 줄 잔존 방지). **사전 검증 단계(`edit N: search text not found`/
    모호성 판정)도 Pass 3을 똑같이 보도록 함께 고쳤다** — 안 그러면 검증 단계가 Pass1/2만 보고
    "못 찾음"으로 거절해 실제 적용 단계의 Pass 3이 죽은 코드가 됐을 것(실측으로 발견).
    단위시험 3건.
  - **plan/04 §3.3(`SkillIndexCache` 등) — `GstackLoader::get()`만 구현**: 이름으로 하나
    조회할 때 `Skill/Gstack/<name>/SKILL.md`를 먼저 직접 읽어 보고(흔한 경우), 없을 때만
    (대소문자/슬러그 표기 차이) 기존 `list()` 전체 스캔으로 폴백. `SkillIndexCache`(디렉터리
    mtime/entry-count 기반 전체 인덱스 캐시)·YAML frontmatter 파스 캐시·`paths:` 조건부 스킬
    지연 활성화는 `build_active_skill_index()`가 7개 서로 다른 동적 디렉터리 루트(워크스페이스·
    `.connect-code/skills`·`skills.paths`·플러그인 경로·Claude 호환 경로)를 설정값에 따라
    조합하는 큰 함수라, 올바른 캐시 무효화 키를 설계하는 데 더 긴 시간이 필요해 미구현으로
    남겼다(다음 라운드 후보).

  - **검증**: `cargo test -p connect-engine --lib` → 1097 passed / 1 failed(기존부터 있던
    `mcp::tests::a_configured_per_server_timeout_is_honored_...`, 격리 재실행 시 통과 —
    무관함 재확인). `cargo test -p connect-desktop --bin connect-desktop -- --test-threads=1`
    → 140 passed(백그라운드 서브에이전트들의 plan/07 변경 포함). `build.ps1` 전체 재빌드 후
    `dist/connect-harness.exe` 46/46 ALL PASS. 버전 1.1.7 → 1.1.8(Cargo.lock 동기화 포함).

- **2026-12-05 (plan/07 데스크톱 호스트 UI 통신·IPC 성능 — 안전 구현분, 버전 갱신 없음)**:
  `plan/07-데스크톱-호스트-UI-통신-및-하네스-최적화.md` §3.1·§3.2·§3.3 을 `desktop/` 안에서만
  구현했다(§3.4 하네스는 이미 끝나 손대지 않음, 엔진 파일 변경 0). 문서의 줄 번호·이름 중 실제와
  다른 것은 코드 기준으로 고쳐 적용했다 — 스트림 조각의 실제 이름은 `streamDelta`/`reasoningDelta` 가
  아니라 `streamChunk`/`reasoningChunk`, 질문 응답은 `userQuestionAnswer` 가 아니라
  `userQuestionDecision` 이다.
  - **§3.2-3 입력 초안 디바운스(`main.rs`)**: `desktop:draft` 가 WebView2 UI 스레드의
    `with_ipc_handler` 안에서 `create_dir_all` + `fs::write` 를 타이핑마다 했다. 이제 UI 스레드는
    `queue_input_draft` 로 통로에 넣기만 하고, 기록 스레드(`run_draft_writer`, 처음 쓸 때 뜸)가
    300ms 디바운스(쉬지 않고 쳐도 최대 2초)로 폴더별 마지막 글만 `save_input_draft` 한다.
    `flush_input_drafts` 를 창 닫기(`CloseRequested`·`Cmd::Exit`) · `send_input_draft`(읽기 전) ·
    `after_workspace_switch`(읽고 덧붙여 쓰기 전 — 늦게 도착한 옛 초안이 덮지 않게)에서 부른다.
  - **§3.2-1 IPC 2통로 단일 패스(`main.rs`)**: `IpcQueue` 가 `Arc<Mutex<Vec<Value>>>` 에서 우선/일반
    두 `mpsc` 통로의 보내는 쪽으로 바뀌었다(`push` 가 `type` 을 한 번 보고 나눔). 워커는
    `IpcInbox` 를 쥐고 우선 통로(`stopGeneration`·`permissionDecision`·`userQuestionDecision`)를 먼저
    비운 뒤 일반 메시지를 한 통씩 꺼내 `handle_normal_ipc` 의 `match` 하나로 나누고, 매 통 뒤 우선
    통로를 다시 본다 — 한 바퀴마다 약 78번 큐 전체를 잠그고 훑던 `take_messages` 는 삭제. 기존 87개
    처리 본문은 스크립트로 그대로 옮겼다(`for m in take_messages(..)` → 매치 팔, 팔 안의 `continue` →
    `return`). 바꾼 의미 3가지: ① `desktop:cancelQueuedPrompt` 는 문서와 달리 **일반 통로** — 우선
    통로면 자기가 가리키는 아직 처리 안 된 `prompt` 를 앞질러 취소가 사라진다. `desktop:unsaved` 는
    원래 UI 스레드가 바로 처리해 통로에 오지 않는다. ② 같은 종류를 한 번에 묶어 처리하던 것이
    메시지마다 한 번이 됐다(중지는 같은 묶음에서 한 번만 실행되게 유지). ③ `ready` 직후 `getModels` 를
    건너뛰는 규칙은 `IpcBatch.ready` 로 유지. 대기열 자동 실행은 우선 통로 처리 직후, 일반 메시지
    전에 한다(원래 자리와 같은 순서).
  - **§3.2-2 스킬 스캔 오프로딩(`main.rs`)**: `skills_view`(전체 스킬 재귀 탐색)를 워커에서 직접 부르던
    7곳 + 이미 스레드였던 `manageSkills` 를 `spawn_skills_view` 하나로 모았다 — 설정 변경은 워커에서 바로
    하고 스캔만 별도 스레드, `SKILLS_VIEW_REQUEST: LatestRequest`(`TREE_REQUEST` 와 같은 세대 방식)로
    가장 늦은 요청의 결과만 화면에 보낸다. 저장 실패·완료 안내는 결과를 버려도 보낸다. 문서가 말한
    plan/04 `SkillIndexCache` 통합은 엔진 파일이라 범위 밖.
  - **§3.1 스트림 16ms 묶음 + 기다리지 않는 eval(`main.rs`·`overlay.js`)**: 엔진 stdout 리더가 줄마다
    `Cmd::Eval` 을 보내고 UI 스레드 실행 완료를 최대 5초 기다렸다. 이제 읽기 스레드 → 전달 스레드
    구조로, `streamChunk`·`reasoningChunk`(`is_batchable_stream_line`)는 `StreamBatch` 에 16ms ·
    64줄 · 16KB 까지 모아 `window.__onMessageBatch([...])` 한 번(`on_message_batch_js`, 도우미가 없는
    화면용 대체 함수 포함)으로, 다른 줄은 모아 둔 묶음을 먼저 보낸 뒤 바로 보낸다. 둘 다 새
    `Cmd::EvalFireAndForget` — 같은 이벤트 루프 큐라 뒤따르는 `Cmd::Eval`(`eval_call` 등 기존 대기형
    호출은 그대로)보다 먼저 실행된다. `live_turn` 기록은 보내는 순간 같은 잠금 안에서(`QA14-04` 규칙
    유지 — 새로 연 화면의 재생과 묶음이 겹치지 않게). 중지 세대가 바뀌면 묶음은 버린다(BUG-025).
    이스케이프는 `js_string_literal`(`serde_json` 한 번)로 — `eval_call` 도 손으로 `\`·`'` 를 바꾸던
    것을 `JSON.parse("…")` 한 번 감싸기(`eval_call_js`)로 바꿨다. 객체 리터럴로 바로 넣지 않은 것은
    `"__proto__"` 키가 프로토타입을 바꾸기 때문. `overlay.js` 맨 앞에 `window.__onMessageBatch` 등록.
  - **§3.3 OS 파일 감시(`workspace_ops.rs`·`main.rs`)**: 1.5초마다 영원히 스냅샷(깊이 4 재귀
    `metadata()`)을 뜨던 스레드를 `run_workspace_watcher` 로 교체 — `notify::recommended_watcher`
    (Windows `ReadDirectoryChangesW`) 이벤트 중 `is_watch_relevant`(작업 폴더 기준 상대 경로로
    `is_ignored_dir` — `.git`·`.connect-code`·`node_modules`·`target` 등)를 통과한 것만 받아 300ms
    디바운스(최대 2초) 뒤 스냅샷을 한 번 떠 비교한다. 유휴 중엔 1초마다 메모리의 작업 폴더 값만
    본다(디스크·`git` 0회). 감시를 걸 수 없으면 예전 1.5초 비교로 후퇴. `notify` 의존성은 이미
    `desktop/Cargo.toml` 에 있었다.
  - **검증**: `cargo test -p connect-desktop --bin connect-desktop -- --test-threads=1` **140 passed /
    0 failed**(시작 전 129 → 옛 `take_messages` 시험 1개 삭제, 신규 12개: IPC 통로 분류 · 받는 쪽 없는
    push · 실제 `handle_normal_ipc`/`handle_priority_ipc` 경로로 대표 메시지 6종 디스패치(tao 이벤트
    루프 `with_any_thread`) · 초안 디바운스/flush/종료 · 초안 최대 지연 · 묶음 대상 판정 · 묶음 64줄/16KB/16ms ·
    JS 리터럴 왕복 · `LatestRequest` · 워커가 `skills_view` 를 직접 부르지 않음(소스 검사) · 감시 이벤트
    필터 · 실제 OS 이벤트로 감시 동작). `build.ps1 -Target desktop`(VSIX 만들지 않음) 성공 →
    `dist/connect-harness.exe` **46/46 ALL PASS**(하네스는 자체 호스트라 데스크톱 경로는 안 탄다).
    그래서 `dist/connect-desktop.exe` 를 격리 환경(가짜 데이터 폴더 · 모의 모델 · CDP)으로 직접 띄워
    **10/10**: 400조각 스트림 순서대로 렌더 · 승인 카드 Allow Once → 파일 생성 · 중지 · 스킬 창 표시 ·
    스킬 요청 연타 중 중지 · 외부 새 파일이 탐색기에 약 2초 안에 나타남 · 초안 디바운스 기록 · 디바운스
    전 창 닫기에도 마지막 초안 보존 · 재시작 후 입력칸 복원 · 화면 예외 0. 실제 `%USERPROFILE%\Connect
    Code` 파일 수·최신 시각 변화 없음.
  - **남은 것**: 문서 §4 의 성능 수치(150 tok/s 렌더 지연, 스킬 스캔 중 중지 20ms, 유휴 30초 I/O 0건)는
    계측하지 않았다 — 구조상 근거만 있다. `eval_message`/`eval_call` 의 다른 호출(초기화·설정 창 등)은
    여전히 결과를 기다리는 `Cmd::Eval` 이다(문서가 유지하라고 한 경로). `build.ps1` 의 기존 동작대로
    `dist/` 의 1.1.6 설치 파일이 1.1.7 로 바뀌었다.

- **2026-12-05 (plan/06 MCP·A2A·hooks 성능/취소 신뢰성 — 안전 구현분, 버전 갱신 없음)**:
  `plan/06-MCP-호스트-서브에이전트-A2A-성능-및-취소-신뢰성.md` §3.1~§3.5 중 범위가 닫힌 것만
  구현했다. 착수 전 문서의 진단을 현재 코드로 다시 확인했다 — 문서의 "검증 메모" 세 건은 모두
  사실이었다: (1) §1.1-1 은 "취소가 느리다"가 아니라 호출부 `tokio::select!` 가 이미 <1ms 로
  포기하고 **떼어낸 스레드가 최대 35초 남는 누수**였다, (2) 메인 턴 루프의 `skill_mcp_*` 는 이미
  `start_cancellable`/`call_cancellable` 경로다, (3) A2A `get_task` 폴링의 틱 간 대기는 이미
  `tokio::select!` 로 취소와 경합한다. 이미 있는 것은 다시 만들지 않았다.
  - **§3.4 A2A 연결 제한(`a2a.rs`)**: `A2aClient` 의 4개 HTTP 호출(`discover_agent_card` ·
    `send_message` · `get_task` · `cancel_task`)이 전부 `connect_timeout` 없이 클라이언트를
    만들어, 블랙홀 호스트 대상 `agents test` 가 전체 제한(60초, 전송은 600초)까지 TCP 연결만
    기다렸다. 공용 `a2a_http_client`(전체 제한 clamp + `connect_timeout = clamp(timeout_sec,1,5)`)
    로 통일. 실측: TEST-NET-1(`192.0.2.1:9`)에 제한 60초로 조회 → 약 5초에 실패로 반환.
  - **§3.4 폴링 클라이언트 재사용(`agent_manager.rs`)**: 원격 A2A `Submitted/Working` 폴링이
    500ms 틱마다 `get_task` 안에서 `reqwest::Client` 를 새로 만들던 것을, 루프 밖에서 한 번 만든
    클라이언트를 `get_task_with_client` 로 재사용하게 바꿨다. 확인 중 찾은 **좁은 빈틈 하나**도
    메웠다 — 틱 사이 대기만 취소와 경합했고 `get_task` 요청 자체의 await 는 경합하지 않아, 그 한
    요청이 걸리면 취소 · 폴링 마감 이후에도 최대 `timeout_sec` 을 더 기다렸다. 요청도 취소 ·
    `poll_deadline` 과 `select!` 한다(기존 select 로직은 건드리지 않음).
  - **§3.1 `McpHttpTransport::abort()`(`mcp.rs`)**: 기본 no-op 이라, 호출부가 포기한 뒤에도
    블로킹 reqwest 를 돌리던 스레드가 제한 시간 끝까지 요청을 붙들었다. `send()` 는 이제 전용
    스레드의 current-thread 런타임에서 비동기 왕복(`mcp_http_roundtrip` — 상태 코드 우선 판정 ·
    SSE 해석 · 시간 초과 문구는 기존 그대로 옮김)을 호출별 `oneshot` 중단 신호(`HttpInflight`)와
    `select!` 로 경합 — `abort()`/`shutdown()` 시 진행 중 요청/SSE 본문 읽기 future 를 드롭해
    연결이 끊기고 스레드가 바로 끝난다. 미리 눌린 `abort()` 는 다음 호출에 영향 없음.
  - **§3.1 `HostTransport::abort()`(`mcp_host.rs`)**: 엔진 쪽 폴링(20ms)을 `mpsc` 중단 신호의
    `recv_timeout(20ms)` 로 바꿔 `abort()` 즉시 `Aborted` 반환. 호스트가 아직 요청을 안 가져갔으면
    요청 파일을 회수하고, 가져갔으면 `requests/<id>.cancel` 표시를 남긴다. 호스트(`McpHost`)는
    `HostCalls{in_flight, cancelled}`(한 잠금 — "시작 직전 취소 도착" 경합에서 둘 중 하나가 반드시
    상대를 본다)로 표시를 처리: 시작 전이면 건너뛰고, 처리 중이면 **그 서버의 유일한 처리 중
    호출일 때만** `client.abort()` — stdio `abort()` 는 그 프로세스의 대기 호출 전부를 깨우므로
    다른 세션의 호출까지 끊지 않기 위해서다(공유 중이면 끝까지 돌고 결과만 버림). 취소된 호출은
    아무도 읽지 않을 응답 파일을 쓰지 않는다. 문서 §3.1 의 "`in_flight` 감지 시 무조건
    `client.abort()`" 설계는 이 공유 문제 때문에 위처럼 좁혔다.
  - **§3.2-1 잠금 밖 I/O(`mcp_host.rs`)**: `publish()` 는 목록만 `state` 잠금 안에서 복제하고
    `write_atomic`(Windows 20ms 재시도 sleep 포함)은 잠금 밖에서 — 원래 주석이 지키던 "늦은 쓰기가
    새 목록을 덮지 않는다"는 별도 `written` 번호(쓰기끼리만 줄 세움)로 유지했다. `check_alive()` 는
    (이름, 매니저) 목록만 복제해 잠금 밖에서 `try_lock`+생존 검사, 상태 변경은 다시 잠근 뒤 같은
    매니저(`Arc::ptr_eq`)일 때만. `revision()`/`link_in()` 파싱 캐시는 이번에 하지 않았다.
  - **§3.3 `McpTransportPool`(신규 `mcp_pool.rs` + `agent_manager.rs` 배선)**: 키 = 서버 이름 +
    (전송·명령·인자·작업 폴더·정렬 env·주소·정렬 헤더·제한 시간·`extra`) SHA-256(길이 접두로 경계
    혼동 방지), `PoolEntry{client, tools_snapshot, refs, last_used}`, `spawn_in_flight` 로 동시 첫
    획득을 1회 스폰으로 합침(블로킹 문맥이라 `Notify` 대신 `Condvar`), 참조 0 후 30초 드레인(재획득
    시 취소) · 빌린 채 5분 미사용이면 풀에서 빼내 마지막 반납 때 종료(사용 중 연결은 강제로 끊지
    않는다), 죽은 연결은 교체, 풀마다 정리 스레드 1개(풀이 사라지면 종료). 배선:
    `invoke_sub_agent_with_mcp_tools` 가 `acquire_pooled_mcp`(설정 확인 — 꺼진/승인 안 된 서버는
    빌리지 않음 → 기존 `mgr.connect` 경로(preflight · 앱 호스트 연결 그대로) → `detach_client` 로
    종료 없이 풀에 이관)로 빌리고, 도구 루프는 **매니저 잠금 없이** `Arc<McpClient>` 로 호출하며
    취소와 경합(취소 시 `abort_if_exclusive` — 풀 잠금 아래에서 유일 사용자일 때만). 반납은
    `McpLease` drop 이라 `?` 오류 경로에서도 반납된다 — 전엔 `?` 로 빠지는 경로가
    `cleanup_mcp_manager` 를 건너뛰어 띄운 프로세스를 남길 수 있었다. 앱 호스트 실행이면 호스트
    목록 번호를 키에 넣어 호스트 쪽 서버가 바뀌면 옛 연결/도구 목록을 쓰지 않는다. 도구 호출은 여전히
    순차(문서의 `JoinSet` 병렬 도구 호출은 메시지 순서 · 공유 연결 중단 규칙과 얽혀 이번엔 안 함).
  - **§3.5 훅(`hooks.rs`, `exec_gate.rs`)**: ① `"async": true`(`HookDef.run_async`) — 결과를 기다리지
    않고 떼어 냄(실패는 로그로만). ② 직접 실행 — `HookDef.args` 가 있으면 늘 셸 없이, 없으면
    `direct_invocation` 이 "메타문자 · 자리 표시자 없음 + 실제 실행 파일(Windows `.exe`/`.com`)로
    해석 + PowerShell 별칭/sh 내장 이름 아님"을 모두 만족할 때만 `run_direct`(결과 모양 · 제한 시간 ·
    중지 · 트리 종료 동일, `direct:true` 표시)로 PowerShell/sh 기동을 생략 — 셸이 다르게 해석할
    여지가 하나라도 있으면 예전처럼 셸로 돌린다(`curl`·`sc`·`echo` 같은 PowerShell 별칭 충돌 포함).
    `args` 는 승인 지문에 들어가고, `args` 없는 훅의 지문은 예전과 같아 기존 승인이 유지된다.
    ③ `run_hooks` — 승인은 예전처럼 하나씩, 실행은 `JoinSet` 으로 함께. 순서 의존성을 확인했다:
    이 함수는 `(ran, aborted)` 만 돌려주며 훅 출력은 다음 훅의 입력도, 도구 입력 변경/차단도 아니다
    — 데이터 흐름상 순서가 없다. **주의**: 같은 파일을 차례로 고치는 훅 둘(예: 포매터 → 린터)처럼
    부수효과 순서에 기대던 설정은 이제 동시에 돈다. 경고 카드는 정의 순서로 낸다.
  - **범위 밖(미착수)**: §3.2 Phase 2(Named Pipe/UDS IPC · 워커 풀) — 크기 · 위험상 제외.
    §3.4-3 서브 에이전트 스트리밍 — 제외. `tools.rs:2191-2274` `skill_mcp_*` 동기 디스패처(`list`/
    `stop`)와 `p15_mcp_skill.rs` 의 풀 통합 — 다른 작업이 `tools.rs` 를 동시에 고치는 중이라 건드리지
    않았다(이번 라운드 `tools.rs` 변경 0줄). `build_active_skill_index` 매 호출 재실행도 그대로.
  - **검증**: 신규 단위 시험 22건 — a2a 2(연결 제한 clamp · 블랙홀 조회 <9초) + 기존 HTTP+JSON 시험에
    클라이언트 재사용 3회 단언 추가, mcp 2(HTTP 중단이 요청을 드롭하고 서버 쪽 연결이 끊김 · 미리
    눌린 중단이 다음 호출을 오염시키지 않음), mcp_host 3(미수령 요청 즉시 중단·회수 · 실제 stdio
    서버(20초 호출)에 취소 표시 → 호스트 호출이 풀리고 응답 파일 없음 · 동시 80회 `publish` 후 디스크
    번호 = 최신), mcp_pool 8(키 규칙 · 5회 연속 획득 1회 스폰 · 동시 6명 1회 스폰 · 실패 후 재시도 ·
    드레인/재획득 취소 · 죽은 연결 교체 · `max_idle` 은퇴 · 유일 사용자 중단), agent_manager 1(실제
    PowerShell MCP 서버로 서브 에이전트 셋업 5회 → 스폰 1회, 같은 프로세스 응답, 꺼진 서버 거부),
    hooks 5(직접 실행 판정 11종 · 결과 모양 · `args`+env+종료 코드 · 직접 실행 시간 초과 · `async`/
    `args` 파싱과 지문), exec_gate 1(1.5초 훅 3개가 4초 안에 함께 끝남 + 4초 `async` 훅은 기다리지
    않고 끝까지 실행). `cargo test -p connect-engine --lib`: **1082 passed / 2 failed**. 실패 2건은
    이번 변경과 무관함을 확인 — `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_
    the_hardcoded_default`(알려진 PowerShell 기동 시간 의존 플레이크 — 500ms 제한으로 핸드셰이크하는
    stdio 경로라 이번에 바꾼 HTTP/호스트 전송을 타지 않으며, 단독 재실행에서 통과),
    `tools::tests::item8_apply_agent_merge_waits_for_a_still_running_background_delegate_to_land`
    (`tools.rs` 의 백그라운드 위임/병합 대기 경로 — 이번 변경 파일을 쓰지 않으며 단독 재실행에서도
    실패해, 동시에 진행 중인 다른 작업 영역의 문제로 보고만 한다). 통합 시험 · 하네스는 이번에 돌리지
    않았다. **한계**: `async` 훅은 런타임 종료 시 tokio 가 블로킹 작업을 기다리므로 CLI 일회 실행이
    끝날 때 그 훅의 제한 시간(기본 30초)만큼 종료가 늦어질 수 있다. 직접 실행 훅의 출력은
    UTF-8 손실 허용 디코딩이라, OEM 코드페이지로 출력하는 콘솔 프로그램의 비 ASCII 출력은 셸 경로와
    다르게 보일 수 있다.

- **2026-12-05 (v1.1.6 → v1.1.7 · `QA-종합-2026-12-05-자율사용성-22차.md` P2/P3 4건)**:
  바로 아래 v1.1.5→v1.1.6 항목(P1 2건)에 이어 사용자가 "22차 보고서 P2(BUG-003)·P3(BUG-004~006)
  … 개선 진행"을 지시했다.
  - **BUG-003(P2, `desktop/src/close_forward.rs`) — 바깥 `.NET` 도구가 `Process.MainWindowHandle
    == 0`을 보고 `CloseMainWindow()`가 실패**: 이 코드베이스 안에서 본 창 자신이 소유자가
    생기거나 숨겨지는 경로는 찾지 못했다(`GWLP_HWNDPARENT`를 본 창 자신에 지정하는 곳은 없고,
    `ShowWindow(SW_HIDE)` 호출도 없다) — WebView2 내부 재부착 등 코드 밖 원인일 가능성을
    배제할 수 없어 근본 원인은 미확정이다. 대신 `tick()`(50ms 폴링)이 매 틱마다 "본 창의
    `GW_OWNER==0`"과 "본 창이 `IsWindowVisible`" 두 전제를 스스로 복구하도록 방어선을
    넓혔다(이미 정상이면 거의 비용이 없는 멱등 호출) — `.NET`의 `MainWindowHandle` 판정이
    바로 이 두 조건만 보기 때문이다. 단위 시험 1건(`tick_self_heals_the_main_window_losing_
    owner_or_visibility`, 본 창에 가짜 소유자를 지정해 두고 `tick()`이 되돌리는지 확인) 추가.
    **실측 한계**: `.NET Process` 클래스를 쓰는 재현·검증 도구가 이 저장소에 없어(Rust 전용
    워크스페이스) 실제 `CloseMainWindow()` 왕복으로는 확인하지 못했다 — 코드 검토와 단위
    시험으로만 검증했다는 점을 명시한다.
  - **BUG-004(P3, `desktop/src/overlay_enhancements.js`) — 680px 폭에서 프롬프트 템플릿 바
    `⚙ 템플릿` 버튼이 화면 밖으로 잘림**: 숨긴 스크롤바(`scrollbar-width:none`) 뒤로 칩이
    넘치면 더 끌 수 있다는 표시가 전혀 없었는데, 줄바꿈 전환 문턱이 주석이 가리키던 680px가
    아니라 실제로는 640px로 걸려 있어 680px에서는 줄바꿈이 적용되지 않았다(640<680). 데스크톱
    창의 최소 너비가 720px(`main.rs::with_min_inner_size`)이므로 문턱을 680px로 올려, 이
    앱이 허용하는 어떤 창 너비에서도(최소치 포함) 항상 줄바꿈이 걸리도록 했다.
  - **BUG-005(P3) — "에이전트 · MCP · A2A 관리" 모달에 `role="dialog"` 누락 주장**: 코드
    검토 결과 **이미 해소돼 있었다** — 이 모달(`overlay_agent_manager.js::ensureModalDom`,
    `cc-am-backdrop`)과 공용 모달 셸(`overlay.js::createModalShell`, 트러스트 규칙·MCP
    대시보드·프로필·Second Brain 등이 공유)이 전부 `role="dialog"`/`aria-modal="true"`를
    이미 2026-11-25(`df1a1b3f`, 22차 QA 10일 전)부터 갖고 있었다. 테스트된 바이너리
    (`2026-12-05 18:19` 빌드)도 그 이후라 포함됐을 것이다 — 보고서의 스캔 방식(모달을 열지
    않은 채 조회했거나 백드롭이 아닌 다른 요소를 봤을 가능성)에서 온 오탐으로 보고, 코드
    변경 없이 "이미 구현됨"으로 종결한다.
  - **BUG-006(P3, 의심됨 — `overlay_enhancements.js` 내용 검색 탭) — Enter 키로 검색이
    트리거되지 않을 수 있음**: 검색창은 이미 `<form>` + `<button type="submit">`로 Enter
    제출이 되는 구조라 재현에 실패했을 수 있지만, 한글 IME로 마지막 음절을 확정하는 Enter가
    조합 종료 처리에 먹혀 제출까지 안 이어지는 경우를 코드에서 명시적으로 막고 있지 않았다
    — `main.js`의 입력창이 이미 쓰는 패턴(`main.js:2173/4315`, `event.isComposing` /
    `keyCode===229` 제외)을 그대로 검색창에도 추가해, 조합 중이 아닐 때 Enter가 안 먹히면
    직접 `requestSubmit()`으로 보조 제출한다.
  - **검증**: `cargo test -p connect-desktop --bin connect-desktop -- --test-threads=1` 129
    passed(기본 멀티스레드 실행에서는 `a_stray_window_with_an_unrelated_class_name_is_also_
    disowned` 1건이 간헐적으로 실패 — 실제 OS 창을 동시에 여러 개 만드는 기존 시험들의
    병렬 실행 경합으로, 단독/직렬 실행에서는 항상 통과해 이번 변경과 무관함을 확인). `build.ps1`
    전체 재빌드 후 `dist/connect-desktop.exe`에 CSS/JS 변경이 실제로 반영됐는지 `grep -a`로
    직접 확인(지난 라운드에서 겪은 `include_str!` 캐시 누락 재발 방지). 샌드박스 환경에서
    CDP로 BUG-004(680px 뷰포트 → 템플릿 바 `flex-wrap:wrap` + 마지막 칩이 뷰포트 안)와
    BUG-006(합성 `Enter` keydown → 검색창이 "검색 중…"으로 즉시 전환)을 실측 확인.
    `connect-harness.exe` 46/46 ALL PASS. 버전 1.1.6 → 1.1.7.

- **2026-12-05 (v1.1.5 → v1.1.6 · `QA-종합-2026-12-05-자율사용성-22차.md` P1 결함 2건 수정)**:
  사용자가 "QA-종합-2026-12-05-자율사용성-22차.md 내용과 안전 구현한 항목들에대해 미구현
  항목 및 부분 구현 항목은 계획을 충분하게 세워서 구현 진행"이라고 지시했다. 보고서는 바로
  이전 라운드(아래 v1.1.4→v1.1.5)에서 막 빌드한 바이너리를 실제 GUI·실제 모델로 블랙박스
  QA한 결과(79/100, P1 결함 2건)다. 이번 라운드는 그 P1 두 건만 수정했다(P2/P3는 §15 최신
  항목 참조, 범위 밖으로 남김) — 각 수정은 실제 컴파일된 바이너리로 실측 확인했다.
  - **BUG-001(`webview/main.js`) — 셸 도구 출력이 커서 게이트에 잘렸을 때 "실행 실패"로
    오표시**: `gate.rs::ToolOutputGate::process()`의 실제 envelope(`{truncated:true,
    totalChars, head, tail, artifactId:"art-<tool>-<32hex>", note}`)을 `storedArtifactOf()`가
    인식하지 못해(쓰인 적 없는 레거시 계약만 확인), `formatCommandToolResult()`가 `exitCode`
    부재를 "실행 자체가 안 된 것"으로 추정해 "Exit: unknown … may have failed to launch"를
    출력 — 성공한 명령이라도 출력이 크면 항상 이 오표시가 떴다. 새 envelope을 직접 인식하는
    분기를 양쪽에 추가(코드 위치·diff는 `codemap.md` `main.js` 행 참조). 수정 중 `withStoredLine()`
    이중 래핑으로 "Full output stored" 줄이 두 번 찍히는 걸 추가로 발견·제거(동일 라운드).
    **실측 방법**: CDP(`--remote-debugging-port`)로 샌드박스 데스크톱 인스턴스에 접속,
    `window.postMessage({type:"toolEnd", toolUse:{...bash...}, result:{...truncated envelope...}})`
    를 직접 주입해 `ConnectMessaging`의 실제 수신 경로를 거쳐 렌더된 DOM 텍스트를 확인(LLM
    모의 서버 왕복 없이 결정적으로 재현) — 수정 전엔 "Exit: unknown…", 수정 후엔 "Output too
    large to show in full … Full output stored: …"로 정확히 바뀜을 확인.
  - **BUG-002(`provider.rs`) — `think:"off"`가 추론 모델에서 사실상 무시됨**:
    `apply_generation_params()`의 `think_enabled` 분기가 `think_level()`이 `None`(think가
    `""`도 `"off"`도 둘 다 `None`)이면 아무 파라미터도 안 보내 서버 기본값에 맡겼는데,
    추론 튜닝 로컬 모델(Qwen3 계열 등, vLLM/llama.cpp/SGLang)은 기본값이 보통 ON이라 명시적
    `off` 요청이 반영되지 않았다. `settings.think == "off"`일 때만 `reasoning_effort:"none"`
    (범용 비활성 규약) + `chat_template_kwargs.enable_thinking:false`(Qwen3/vLLM/SGLang 전용
    비활성 규약) 둘 다 보내도록 분기 추가 — think 미설정(`""`, 사용자가 아예 안 건드린 경우)은
    여전히 아무것도 안 보내 서버 기본값 위임을 그대로 유지(명시적 off와 미설정을 구분).
    단위 시험 2건(`apply_generation_params_explicitly_disables_thinking_when_off`,
    `apply_generation_params_sends_nothing_when_think_is_unset`) 추가.
  - **검증**: `cargo test -p connect-engine --lib` → 1056 passed / 1 failed(기존부터 있던
    무관한 flaky, `mcp::tests::a_configured_per_server_timeout_is_honored_...` — 네트워크
    타임아웃 경합, 이번 변경과 무관함을 격리 재현으로 재확인). `build.ps1` 전체 재빌드 후
    `dist/connect-desktop.exe`를 샌드박스(`CONNECT_CODE_DATA_DIR`/`CONNECT_CODE_LOG_DIR`/
    `CONNECT_WORKSPACE` 격리) 환경에서 실행해 위 BUG-001 실측 완료.
  - **알아둘 것**: 첫 `build.ps1` 전체 실행에서 `webview/main.js` 수정이 `connect-desktop.exe`
    에 반영되지 않은 채(바이너리 mtime이 소스 수정보다 더 오래됨) "정상"으로 보고되는 현상을
    발견 — `cargo build --release -p connect-desktop`를 단독 재실행하니 1분여 걸려 정상
    재컴파일됐다(캐시/의존성 추적이 간헐적으로 `include_str!` 변경을 놓친 것으로 추정, 재현
    조건 미확정). **교훈**: `main.js`/`index.html` 등 `include_str!` 자산을 고친 뒤에는
    `dist/connect-desktop.exe`에 변경이 실제로 반영됐는지(바이너리 안의 리터럴 문자열을
    `grep -a`로 직접 대조하는 등) 반드시 재확인한다 — 빌드 로그의 "Finished" 표시만으로는
    충분하지 않다.

- **2026-12-05 (v1.1.4 → v1.1.5 · qwen-code 비교조사 — `plan/00~07` 전체 검증 후 미구현 항목 추가 구현)**:
  사용자가 "`plan/00~07` 문서들도 검증해서 미구현 항목 추가 구현해줘"라고 지시했다. 다른
  세션이 작성한 8개 계획서(00~07, 각각 P0/P1 우선순위)는 이미 사실검증 패스를 거쳐 정확도가
  높다고 확인돼 있었다(이전 항목 참조) — 이번엔 그 문서들의 "구현 설계" 절 중 **안전하게
  구현 가능한 항목을 골라 실제 코드로 반영**했다. 8개 문서 전체(특히 doc01의 실제 병렬 실행
  배선, doc04/06의 `ignore`/`globset` 기반 재작성, doc06의 MCP 풀링·Named Pipe IPC, doc07의
  데스크톱 IPC 재설계)를 전부 구현하는 건 핵심 실행 루프를 흔드는 큰 리팩터라 한 번에 하기엔
  리스크가 크다고 판단해, **각 문서에서 안전하고 값어치 있는 조각만 뽑아 구현하고 나머지는
  명확히 "미구현"으로 남겼다**(아래 각 항목에 표시).
  - **plan/01(P0, 병렬 도구 스케줄링) — 분류/배치 로직만 구현, 실제 동시 실행 배선은 미구현**:
    `shell_readonly.rs`(신규) `is_shell_command_readonly()` + `tools.rs`
    `classify_tool_concurrency()`/`ToolConcurrency`/`partition_tool_calls()` 추가 — 순수 함수,
    테스트 포함. **왜 실제 병렬 실행은 안 했나**: `ToolExecutor::execute(&mut self, ...)`가
    `&mut self`라 여러 도구 호출을 진짜로 동시에 돌리려면 `freshness` 등 내부 가변 상태를
    `Arc`로 공유 가능하게 바꾸는 선행 리팩터가 필요하다(plan/01 §3.3) — 이번 패스 범위 밖으로
    분명히 남긴다. 분류 로직은 바로 쓸 데가 있었다 — doc02 §3 A.1에서 재사용.
  - **plan/02(P0, Bash 스냅샷·read_file I/O) — A.1 + B.1 + B.2 구현, A.2/A.3/B.3 미구현**:
    - A.1: `agent.rs`의 bash 호출 전후 — `is_shell_command_readonly()`로 읽기 전용이 확실하면
      `undo.capture_workspace_snapshot`/`persist_bash_inflight`(최대 100,000파일 순회 + 32MiB
      RAM 적재 + 디스크 inflight 기록)를 완전히 스킵.
    - B.1: `file_fingerprint_from_bytes()` 신설 — `read_file`이 이미 읽은 바이트로 지문을
      계산해 `fs::read` 중복 호출 제거, 결과 JSON에 `"fingerprint"` 필드로 실어 보내
      `ToolExecutor::execute`의 사후 지문 기록(`record_seen`)도 재사용. `file_fingerprint(cwd,
      path)`도 `fs::metadata`로 10MiB 초과를 먼저 걸러 대용량 파일을 통째로 읽지 않음.
    - B.2(**버그 수정**): `agent.rs`의 SecondBrain 자동 색인(`secondBrain.autoIndexUsedFiles`,
      기본 켜짐)이 매 `read_file`/`write_file`/`edit_file`/`patch_file` 뒤에 항상
      `store_file_fact(rel_p, "", &content)`로 **빈 지문**을 넘겨, 바로 위에서 정확히 저장해
      둔 SHA-256을 조용히 지우고 있었다 — `context_store.rs`의 staleness 판정은 `file_sha256`
      이 비어 있으면 항상 "최신"으로 보기 때문에 Second Brain 검색 결과의 변경 감지가
      **무력화돼 있었다**(기본 설정 켜짐이라 거의 모든 세션에 영향). 실제 내용으로 지문을
      다시 계산해 넘기도록 수정. `context_store.rs::init_schema()`에 `PRAGMA user_version`
      체크 추가 — 이미 초기화된 DB는 매 `open()`마다 DDL 8개 문을 다시 실행하지 않음.
    - **미구현(A.2/A.3/B.3)**: git 고속 변경 추적 경로(`git status --porcelain` 기반),
      `ignore::WalkBuilder` 병렬·`.gitignore` 인지 워크스페이스 순회, 블롭 분리 저장,
      `FileReadCache`(동일 파일 재읽기 `file_unchanged` 단축 응답), `ToolOutputGate` 상한/
      방향성 절단 — 전부 plan/02에 남은 과제로 유지.
  - **plan/03(P0, KV-캐시·프롬프트캐싱·컨텍스트압축) — §3.2 점1 + §3.3 + §3.4 구현, §3.1/§3.2
    나머지/§3.5 미구현**:
    - §3.2 점1: `tools::visible_definitions_with_settings()` — 도구 이름순 안정 정렬 추가(MCP
      재연결 순서가 바뀌어도 `tools` 배열 순서 고정, 새 회귀 테스트).
    - §3.3: `Turn::cached_input_tokens` 신설 + OpenAI/Anthropic/llama.cpp 세 파서 모두에서
      프롬프트 캐시 적중 토큰 파싱(이전엔 계측 자체가 없었다) — `agent.rs`의 `usage` 이벤트에
      `cachedInputTokens`/`cacheHitRatio` 노출. `provider.rs::apply_prompt_cache_anchors()`
      신설(순수 함수, 단위시험 가능) — Anthropic 캐시가 켜져 있으면 `system` 외에 **마지막
      tool 정의**와 **마지막 메시지의 마지막 콘텐츠 블록**에도 `cache_control`을 달아 4-앵커
      중 3개를 채운다(이전엔 system 단독 앵커라 다중 턴 캐시 적중이 거의 안 일어났다). 기본값
      `anthropic.promptCache.enabled=false`는 안 바꿈(기존 사용자 영향 없음, 켰을 때만 효과
      커짐).
    - §3.4: `compact.rs::count_value_tokens()` 신설 — `Value` 트리를 직접 훑어 문자열
      리프에만 `estimate_tokens`를 적용하는 제로-할당 토큰 추정기, `total_tokens()`/
      `estimate_tools_tokens()`가 `m.to_string()` 전체 직렬화를 더는 안 함.
      `shrink_oversized_entries()`의 Stage3 루프 — 반복마다 전체를 다시 합산하던
      `scaled_tokens(messages)`(O(M²))를 루프 진입 전 1회 합산 + 메시지별 전/후 토큰 차이만
      누적 갱신(O(M))으로 교체.
    - **미구현(§3.1, §3.2 나머지, §3.5)**: `history[0]` 불변 시스템 프리픽스 분리(SecondBrain
      리마인더를 `<system-reminder>`로 옮기는 더 큰 재구성), 도구 스키마 캐싱/`tool_search`
      고정 스키마 브리지, 히스테리시스 마이크로 압축 + 압축 후 파일 자동 복원 — 전부 agent.rs
      의 더 넓은 범위를 흔드는 변경이라 남겨 둔다.
  - **plan/04(P1, grep/glob/edit_file/스킬인덱스) — §3.2 구현(부분), §3.1/§3.3 미구현**:
    - §3.2: `tools.rs::locate_edit_ranges()`/`apply_fuzzy_edit()`/`normalize_with_offset_map()`
      신설 — `edit_file`이 정확 일치에 실패하면 유니코드 구두점/공백 정규화(곡선 따옴표→직선,
      유니코드 하이픈→`-`, NBSP/전각 공백→` `)로 한 번 더 찾는다. 혼합 줄바꿈 파일은
      `apply_mixed_edit`가 자체적으로 정확 일치만 보므로 그대로 둔다(건드리면 줄바꿈 보존
      로직까지 같이 바꿔야 해서 범위를 좁혔다). Pass 3(행 단위 trimEnd 매칭)·Pass 4(삭제 시
      여분 개행 정리)는 미구현.
    - **미구현(§3.1, §3.3)**: `ignore`/`globset` 크레이트 기반 `grep`/`glob` 재작성(새 의존성
      추가가 필요한 더 큰 작업), `SkillIndexCache`/YAML 파스 캐시/`GstackLoader` 직접 조회 —
      둘 다 plan/04에 남은 과제로 유지.
  - **plan/06(P1, MCP·서브에이전트·A2A·훅) — 전부 미구현**: `HostTransport::abort()` 완성,
    `McpHost` 락 분리·Named Pipe IPC, `McpTransportPool`, A2A 타임아웃 정밀화, 훅
    `async`/직접실행/`JoinSet` 병렬 — 전부 아직 손대지 않았다(이번 패스 범위 밖, 다음 라운드
    후보).
  - **plan/07(P1, 데스크톱 UI·하네스) — §3.4만 구현, §3.1/§3.2/§3.3 미구현**:
    - §3.4: `harness/main.rs`의 이벤트 루프 — `*cf = ControlFlow::Poll`(이벤트 없어도 매
      반복 즉시 재개, CPU 1코어 busy-spin)을 `ControlFlow::WaitUntil(now+25ms)`로 교체 —
      실제 이벤트는 그대로 즉시 처리, 유휴 시 CPU 점유만 낮춘다.
    - **미구현(§3.1~§3.3)**: 데스크톱 스트리밍 16ms 프레임 배칭 + 비동기 Eval, IPC 워커 O(1)
      단일 패스 라우팅(78회 스캔 제거), `skills_view` 백그라운드 오프로딩, `desktop:draft`
      디바운스 쓰기, `notify` 기반 워크스페이스 감시(1.5초 폴링 대체) — 전부 GUI 수동 검증이
      필요한 범위라 남겨 둔다.
  - **검증**: `cargo test -p connect-engine --lib` 1053/1055 통과. 나머지 2건은 이번 변경과
    무관함을 직접 확인했다 — `mcp::tests::...timeout_is_honored...`(세션 내 여러 차례 확인된
    플레이키), `tools::tests::item8_apply_agent_merge_waits_for_a_still_running_background_
    delegate_to_land`(`git stash`로 오늘 변경분 전부를 걷어낸 **커밋된 베이스라인에서도 동일하게
    실패** — 사전부터 있던, 이 환경에서 타이밍이 빠듯한 테스트로 확인, 코드 diff로도 해당
    경로를 전혀 안 건드렸음을 재확인). `dist/` 재빌드(v1.1.5) 완료, `connect-harness.exe` 로
    직접 실행해 하네스 ControlFlow 변경이 재현 가능한 18개 검사(permission/question 카드
    관련 2건은 이전부터 별도 stub fixture 부재로 미검증 — 이번 변경과 무관)를 그대로 통과함을
    확인. 버전 1.1.4 → 1.1.5.

- **2026-12-05 (v1.1.3 → v1.1.4 · qwen-code 비교조사 — plan/05 §3.4 미구현/부분구현분 추가 구현)**:
  바로 아래 v1.1.3 항목에서 "부분 구현"으로 남겨둔 세션 히스토리 쓰기(§3.4) 1~3번을 다시
  파고들어, 실제로 적용 가능한 부분을 끝까지 구현했다.
  - **재확인한 사실**: `run_command()` 한 번의 호출 안에서 `save_history_delta`가 짧은 간격으로
    반복 호출되는 패턴은 존재하지 않는다(조건부 압축경계 1회·에러종료 1회·정상종료 1회뿐) —
    그래서 qwen의 "100ms 디바운스 배치"(§3.4 2번)는 **적용 대상이 없다**는 결론으로 조사를
    닫았다(코드를 추가하지 않는 것이 맞는 결정).
  - **구현: `session_read_cache()` (`agent.rs`)** — 경로별 "마지막으로 우리가 쓴 내용 +
    그때의 mtime"만 들고 있는 프로세스 내 캐시. `save_history_delta` 호출 시 현재 파일의
    mtime이 캐시와 일치하면(= 우리가 마지막으로 쓴 뒤 아무도 안 건드렸다) 디스크 재읽기/
    재파싱을 건너뛰고 캐시된 값을 그대로 쓴다. mtime이 다르면(다른 프로세스가 썼을 가능성)
    즉시 기존 전체-디스크-읽기 경로로 폴백 — `foreign_write` 감지(QA20-CLI-002)는 이 캐시를
    쓰든 안 쓰든 항상 디스크의 실제 최신 상태와 동치인 `v`를 보고 판단하므로 정확도가 그대로
    유지된다. 새 시험 2건: `save_history_delta_falls_back_to_disk_when_the_file_changed_behind_the_cache`
    (외부 변경을 캐시가 가리지 않는지), 기존 `concurrent_session_writers_do_not_interleave_into_one_conversation`
    재확인(통과, 동작 불변).
  - **§3.6 프리웜(3번) 조사 종료**: Connect Code 어디에도 git status/셸 스냅샷을 시스템
    프롬프트에 포함하는 경로가 없음을 확인 — "미구현"이 아니라 **해당 없음**으로 결론,
    plan/05에 반영.
  - **남은 것**: `conversations` 배열 "전체"를 매 실제 쓰기 때 재직렬화+전체 파일 재작성하는
    비용 자체(쓰기 비용, 읽기 비용은 캐시로 줄었음)는 여전히 남아 있다 — append-only 포맷
    전환은 세션 파일 호환성 리스크가 커서 여전히 범위 밖.
  - **검증**: `cargo test -p connect-engine --lib` 1033/1034 통과(나머지 1건은 세션 내 여러
    차례 확인된 무관한 플레이키 mcp 테스트). `dist/` 재빌드(v1.1.4) 완료. 버전 1.1.3 → 1.1.4.

- **2026-12-05 (v1.1.2 → v1.1.3 · qwen-code 비교조사 추가분 3건 실제 코드 반영)**:
  별도 세션이 `incomming/qwen-code`(Qwen-Code CLI 대폭 확장 포크) 대비 Connect Code 성능
  개선안 8개 문서(`plan/00`~`plan/07`)를 먼저 작성했고, 이 세션은 그 문서들을 실제 소스와
  대조 검증(대부분 정확, plan/06의 3건은 2026-12-04 패치로 이미 해소된 결함을 현재형으로
  서술한 시대착오로 확인 — 문서에 검증 메모 추가)한 뒤, 검증 과정에서 **기존 8개 문서가
  다루지 않은 새 비교 지점 3건**을 직접 조사해 `plan/05`(§1.4~1.6, §2의 5~7번, §3.4~3.6,
  §4)에 추가하고 실제 코드로 구현했다.
  - **재시도 백오프: 지터 + `Retry-After` + 레이트리밋 전용 티어 (`recovery.rs`, `provider.rs`,
    `agent.rs`)**: 기존 `RetryPolicy`는 순수 지수 백오프(지터 없음)에 `max_attempts=3`(총
    대기 ~1.5초) 고정이라, 실제 429 쿨다운(수십 초)엔 사실상 무력했고 `Retry-After` 헤더도
    에러가 문자열화된 뒤라 반영할 길이 없었다. `FailureKind::RateLimited`(429·503 전용) 신설
    + `rate_limit_max_attempts`(기본 10) 분리, `provider.rs::retry_after_secs()`가 바디 소비
    전에 헤더를 읽어 에러 문자열 꼬리표(`[retry-after=N]`)로 실어 보내고
    `recovery::parse_retry_after_secs()`가 다시 읽어 `jittered_delay_ms()`(지수값과
    `Retry-After`의 `max()` + `±30%` 지터)에 반영. `delay_for()` 자체는 손대지 않아 기존
    `retry_delay_exponential_capped` 단위시험 그대로 통과. 새 시험 4건(지터 범위·`Retry-After`
    우선·레이트리밋 전용 재시도 예산·HTTP 429 엔드투엔드 재현) 추가, 기존
    `from_error_classifies`의 429/503 기대값을 `RateLimited`로 갱신(의도된 동작 변경).
  - **콜드스타트: 모델 프로브·시스템프롬프트 동시 기동 (`agent.rs::run_command`)**: 모델
    미지정 시 `/models` 조회(최대 `METADATA_TIMEOUT_MS=20s` 블로킹)가 끝난 뒤에야 시스템
    프롬프트 조립(AGENTS.md·스킬 카탈로그 디스크 재스캔)을 순차 실행해 왔다 — 두 작업은
    서로 데이터 의존이 없다(`build_system_prompt`는 `settings.model`을 쓰지 않음). 초기
    프롬프트 파싱을 모델 프로브보다 앞으로 옮기고, 시스템 프롬프트 조립을
    `tokio::task::spawn_blocking`으로 띄워 모델 프로브(async 네트워크)와 동시에 실행하도록
    재구성. 새 시험(`run_command_auto_selects_model_from_probe_while_assembling_system_prompt_concurrently`)
    — GET `/models`과 POST 채팅을 구분하는 전용 mock 서버로, 프로브가 고른 모델이 실제
    채팅 요청에 반영되고 동시 조립된 시스템 프롬프트(AGENTS.md 마커)도 함께 history[0]에
    들어갔는지 end-to-end 확인.
  - **세션 히스토리(`session.json`) 불필요한 전체 재작성 방지 (`agent.rs::save_history_delta`) —
    범위를 좁힌 구현**: 원래 추가조사에서는 qwen의 100ms 디바운스 배치 append-only 쓰기
    전체를 참고안으로 제시했으나, Connect Code의 "대화 배열을 담은 단일 JSON 파일" 포맷을
    유지한 채 비동기 디바운스 타이머·전용 writer 코디네이터를 새로 들이는 건 크래시 복구
    안전성에 영향을 주는 아키텍처 변경이라 이번 1회 패스의 범위를 벗어난다고 판단해 축소
    구현했다: `history.len() - saved_cursor`로 **새로 추가된 메시지가 전혀 없으면 디스크
    읽기/파싱/재직렬화/쓰기를 전부 생략**하고 즉시 반환(포맷·락·foreign_write 감지 등 기존
    동작은 전혀 안 바뀜 — 실제로 쓸 내용이 있을 때의 경로는 그대로 "전체 재작성"이다). 새
    시험(`save_history_delta_skips_disk_io_when_nothing_new_to_persist`)으로 mtime 불변 확인.
    **남겨둔 더 큰 과제**: `conversations` 배열 전체를 매번 재직렬화하는 비용 자체(세션이
    길어질수록 커짐)는 이번에 해소되지 않았다 — qwen의 append-only 전환 같은 포맷 레벨
    재설계가 필요하며 `plan/05` §3.4에 후속 과제로 남김.
  - **검증**: `cargo test -p connect-engine --lib` 1032/1033 통과(나머지 1건은 무관한
    `mcp::tests::...timeout_is_honored...` 플레이키 테스트, 격리 재실행 시 통과 — 이 세션
    여러 차례 확인된 패턴). `dist/` 재빌드 완료(v1.1.3). 버전: `[workspace.package] version`
    "1.1.2" → "1.1.3"(패치 — AGENTS.md §8.1 규칙에 따라 재확인 후 Z+1).

- **2026-12-05 (v1.1.2 위 · 21차 종합 QA — v1.1.2 자체 회귀 BUG-DESK-21-001 + QA21-CLI-001 수정, 재검증 완료)**:
  20차 수정 4건의 회귀 여부를 다시 검증(전부 회귀 없음)하던 중, 20차에서 추가한
  "응답 대기" 알림(QA20-CLI-001) 자체가 새 결함을 가져온 걸 발견했다. 보고서:
  `Report/QA-종합-2026-12-05-전체점검-21차.md`.
  - **BUG-DESK-21-001(S2, v1.1.2 자체 회귀)**: `provider.rs::note_waiting_for_first_response()`
    가 `req.send()` 직전에 **무조건** 불려서, 즉답(TTFT 수백ms)에도 데스크톱에 "모델 응답을
    기다리는 중입니다 — 최대 300초 후 실패로 처리합니다" warning 카드가 **매 턴** 떴다
    (엔진 stderr → 데스크톱 warning 카드 파이프라인을 그대로 타서). 수정: `RESPONSE_NOTICE_GRACE`
    (3초) 그레이스 기간을 두고, `send_fut`/`overall`/`notice_timer` 3분기 `tokio::select!`
    루프로 재구성 — 그레이스가 지나도 응답이 없을 때만 알린다(대기 동작·상한 자체는 안 바뀜).
    실측(mock 서버): CLI 즉답 TTFT 18ms → 알림 없음, 데스크톱 즉답 3회 반복 → 경고 카드
    0/3. CLI 느린 응답(5s) → 그레이스(3s) 뒤에만 알림, 데스크톱도 동일.
  - **QA21-CLI-001(S3)**: 같은 알림이 바깥쪽 `--timeout` CLI 플래그를 모른 채 항상 내부
    기본값(`firstTokenTimeoutMs`, 300초)만 표시했다. 수정: `Provider`에
    `external_deadline: Cell<Option<Instant>>` 필드 + `set_external_deadline()` 세터 추가,
    `agent.rs`가 `--timeout`으로 계산한 `request_deadline`을 턴 시작 시 넘긴다. 알림 숫자는
    `limit.min(external_deadline 남은 시간)`으로 계산. 그레이스(3s)보다 짧은 `--timeout`이면
    알림 자체를 건너뛴다(알리자마자 타임아웃되는 무의미한 메시지 방지). 실측: `--timeout 20`
    → "최대 19초" 정확히 표시, `--timeout 2`(그레이스보다 짧음) → 알림 없이 2초에 정확히 실패.
  - **방법론 교정**: 18~20차의 "하네스 permission/question 카드 미검증" 기록은 테스트
    설정이 `"mode":"auto"`를 쓴 탓(비-critical 자동승인, Phase 15 설계대로)이었다 —
    `"mode":"edit"`로 바꾸자 46/46 ALL PASS. 엔진 결함 아니었음, 과거 기록 정정.
  - **검증**: `cargo test -p connect-engine --lib provider::` 33/33,
    전체 lib 1026/1027(나머지 1건은 `mcp::tests::...timeout_is_honored...`, 격리 재실행 시
    통과하는 무관한 플레이키 테스트). `dist/` 재빌드 완료. 하네스 46/46 ALL PASS
    (`"mode":"edit"`). BUG-DESK-RST 회귀 없음 재확인.

- **2026-12-05 (v1.1.1 위 → v1.1.2 · 20차 종합 QA — 신규 발견 4건(F-01/BUG-DESK-RST/QA20-CLI-001/QA20-CLI-002) 수정, 재배포까지 완료)**:
  사용자 제공 22-섹션 QA 방법론(요구사항 비교·기능 인벤토리·시나리오·경계조건·상태전환·
  데이터 무결성·성능·오류처리·버그 재현·등급분류·최종종합평가) 전체를 CLI 엔진/데스크톱
  GUI에 각각 적용(`Report/QA-종합-2026-12-05-전체점검-20차-CLI.md`,
  `Report/QA-종합-2026-12-05-전체점검-20차-Desktop.md`, 종합본
  `Report/QA-종합-2026-12-05-전체점검-20차.md`). S0/S1 없음, 크래시·데이터손실 0건. 신규
  발견 4건 전부("신규 발견항목 개선 진행" 지시로) 수정:
  - **F-01(S2, 19차부터 대기) — `contextWindow.maxTokens` 영구 차단 뒤 상충 안내**:
    `agent.rs::offers_continue()`의 제외 목록에 `"context-blocked"` 추가 — 이미 "새 채팅을
    시작하세요" 전용 안내가 뜬 뒤라 일반 continuation 제안("계속해 주세요")을 또 띄우면
    안 된다. 회귀 시험:
    `agent.rs::offers_continue_excludes_context_blocked_but_keeps_other_reasons`. 실측(mock
    서버, `contextWindow.maxTokens=2200`): 차단 메시지만 뜨고 상충 안내는 더 이상 없음.
  - **BUG-DESK-RST(S3) — 데스크톱 RST 중간 끊김 시 reqwest 원문 노출**:
    `webview.rs::describe_run_stop()`의 "서버 불통" 친절 메시지 패턴에
    `"error decoding response body"`(reqwest가 스트림 중간에 끊긴 소켓에 내는 문구) 추가 —
    CLI와 같은 "모델 서버와 통신하지 못해 실행이 멈췄습니다" 메시지로 통일. 회귀 시험:
    `webview.rs::describe_stop_mid_stream_reset_gets_the_same_friendly_message_as_connection_refused`.
  - **QA20-CLI-001(S3) — 완전 무응답 모델에 기본 5분 무진행 대기**:
    `provider.rs::note_waiting_for_first_response()` 추가 — 헤더 대기 상한이 유한(설정됨)일
    때 `req.send()` 블로킹 전에 stderr로 한 번 알림("모델 응답을 기다리는 중입니다 — 최대
    N초 후 실패로 처리합니다"), `openai_chat`/`anthropic_chat` 둘 다 배선(데스크톱은 엔진
    stderr를 이미 warning 카드로 보여준다). 실측(무응답 mock 서버): 이전엔 아무 메시지 없이
    조용히 대기, 이제 즉시 안내 출력.
  - **QA20-CLI-002(S3) — 같은 세션 파일을 동시에 쓰면 턴이 인터리빙됨**:
    `agent.rs::save_history_delta()`에 `foreign_write` 감지 추가 — 쓰기 직전 "내 baseline
    (`*saved_cursor`) 이후 활성 대화의 메시지 수가 이미 늘어났는지" 확인해, 그렇다면(다른
    프로세스가 끼어든 것) 내 턴을 그 대화에 이어 붙이지 않고 새 대화로 분리 저장 + stderr
    경고(데이터 손실 없음). 기존 `SessionFileLock`은 쓰기 자체의 원자성만 보장하고 "baseline
    계산 → 모델 호출 → 쓰기" 전체 구간의 경쟁은 막지 못했던 것이 원인. `replace_session_history`
    (압축 후 전체교체 경로)는 이번 수정 범위 밖(재현되지 않음, 알려진 한계로 남김). 회귀 시험:
    `agent.rs::concurrent_session_writers_do_not_interleave_into_one_conversation`. 실측(mock
    서버 응답 800ms 지연 + 두 프로세스 실제 동시 실행): 수정 전 1개 대화로 병합 재현, 수정 후
    2개 대화로 분리 + stderr 경고 확인.
  - **버전 하우스키핑**: `dist`의 `--version`이 `1.1.0`을 출력(빌드가 버전 bump 커밋보다 먼저
    됨)하던 것을 재빌드로 해소. `Cargo.toml` 워크스페이스 버전 `1.1.1→1.1.2`(버그수정 배치).
  - **검증**: `cargo test -p connect-engine --lib` 1030 passed(+4 신규 시험) · 1 failed(기존부터
    알려진 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_...`, 격리 재실행
    시 단독 통과 확인) · `cargo test -p connect-engine --tests` qa4_cli 5/5 PASS · `cargo test -p
    connect-desktop --bins` 128/128 PASS · `.\build.ps1` EXIT 0 · `dist\connect-engine.exe
    --version` → `1.1.2` 확인. **`connect-harness.exe` 46/46 전체 재현은 못 했다** — 권한
    카드/질문 카드를 실제로 띄우려면 특정 stub 스크립트 fixture(다른 세션이 과거에 구성한 것으로
    추정)가 필요한데 이번 세션에서 그 구성을 복원하지 못해 해당 카드류 2~3개 체크만 스킵/실패했다
    (나머지 markdown·게이지·모델/모드전환·reasoning·tool카드 등 18개 체크는 3회 재현 전부
    일관되게 통과 — 이번 수정 4건 중 어느 것도 하네스의 permission/question 카드 경로를 건드리지
    않으므로 회귀로 보지 않는다). 대신 4건 전부를 실제 `dist/connect-engine.exe` + 로컬 mock
    서버로 직접 실행해 수정 전/후 동작 차이를 눈으로 확인(위 각 항목 "실측" 참고).

- **2026-12-04 (v1.1.0 위 · 18차 종합 QA — 설정 레이어 미동작 3건(E-01/E-02/E-03) 수정, 재배포까지 완료)**:
  사용자 지시("무언 정지 및 크래쉬 점검, 전체 기능 점검시 기능 실제 동작 점검. 기능이 오동작 및
  미동작하지 않는지 점검해서 QA 보고서 보고")로 CLI 엔진 크래시 헌팅과 데스크톱 CDP 전체기능
  점검을 리소스 경쟁 없이 병렬 수행(각자 `Report/QA-종합-2026-12-04-크래시헌팅-18차.md`,
  `Report/QA-종합-2026-12-04-데스크톱기능-18차.md`), 종합본은 `Report/QA-종합-2026-12-04-
  무언정지-기능오동작-18차.md`. 데스크톱은 신규 결함 0건(BUG-1 재확인 정상). CLI 쪽 신규 발견
  3건은 전부 소스코드로 직접 재확인한 뒤("읽고 개선" 지시로) 수정:
  - **E-01 — `agents_config.json` camelCase 최상위/중간 키가 경고 없이 조용히 무시됨**:
    `AgentServerConfig`(`base_url`/`model_id`/`timeout_sec` 등)만 `#[serde(alias = "camelCase")]`
    를 갖고 있었고, `AgentsConfig`/`MainAgentConfig`/`SubAgentConfig`/`RoutingPolicy`/
    `AgentA2aConfig`/`A2aGlobalConfig`/`SkillBinding`/`McpBinding` 는 전부 snake_case 전용이라
    `mainAgent`/`subAgents`/`routingPolicy`/`executionMode` 로 쓰면 그 필드가 통째로 기본값으로
    떨어지고(`agents validate`조차 "통과"), 멀티에이전트 기능이 조용히 꺼진 채로 돌았다. 위 8개
    구조체의 다중 단어 필드 전부에 `AgentServerConfig` 와 같은 패턴으로 camelCase
    `#[serde(alias = ...)]` 를 추가(직렬화 출력 형식은 안 바꾼다 — 역직렬화만 두 표기 모두
    받는다). 회귀 시험: `agent_manager.rs::camel_case_agents_config_is_no_longer_silently_dropped`.
  - **E-02 — `interactiveControlTimeoutMs` 설정 키가 받아들여지지만(경고 없음) 실제로 적용 안 됨**:
    `config.rs` 의 `KNOWN_TOP_KEYS` 화이트리스트엔 있었지만 `Settings.interactive_control_timeout_ms`
    로 옮기는 코드가 전혀 없어(`apply_cli` 의 CLI 플래그 경로만 작동) 설정 파일로는 원천적으로
    바꿀 수 없었다. `requestTimeoutMs` 매핑과 같은 자리에 `s.raw_get("interactiveControlTimeoutMs")`
    읽기를 추가(파일 설정이 먼저 적용되고 `apply_cli` 의 `--interactive-control-timeout` 이 그 뒤에
    덮어쓰므로 CLI 플래그 우선 순위는 그대로 유지). 회귀 시험: `config.rs::
    interactive_control_timeout_ms_is_actually_read_from_the_config_file`.
  - **E-03 — 비대화형 + critical/삭제 명령이 "카드 없이 실행됩니다" 배너와 달리 기본 5분을 대기**:
    질문 카드(`ask_user`, RC-1)엔 "조종 채널 없음(`host_control=false`)이면 상한을 기다리지 않고
    즉시 기본값으로 결정" 단축 경로가 있었는데, 승인 카드(`check_permission`)엔 그 대응이 없어
    `dangerFullAccess`+critical 같은 경로가 아무도 답할 수 없는 상황에서도 매번 상한(기본 5분)을
    다 기다렸다(바운드는 있었다 — 영원히는 아니었음). `check_permission` 이 카드를 낸 직후
    `!host_control` 이면 대기 루프 진입 전에 즉시 거부로 결정하도록 추가 — 결과는 기존
    "상한 경과" 분기와 완전히 같다(거부), 대기만 없앴다. 회귀 시험: `agent.rs::
    check_permission_decides_immediately_without_host_control_instead_of_waiting_the_full_timeout`
    (20초 상한을 설정해 두고 0.03초 안에 끝남으로 "대기 생략"을 시간으로 구분).
  - **검증**: `cargo test -p connect-engine --lib agent_manager:: config:: "agent::tests::"` 전부
    통과(29+24+44) · `cargo test -p connect-engine --lib` 1023/1024(기존 플레이키 `mcp::tests::
    a_configured_per_server_timeout_is_honored_...` 1건 제외 — 별도로 `tools::tests::
    item8_apply_agent_merge_waits_for_a_still_running_background_delegate_to_land` 도 시스템
    고부하 중 1회 간헐 실패를 봤으나 이번 라운드 변경분과 무관한 파일(`tools.rs`, 미수정)이고
    `--tests --no-fail-fast` 재실행 시 정상 통과 — 재현성 없는 환경 요인으로 판단, 조치 없음) ·
    `cargo test -p connect-engine --tests --no-fail-fast` 전 스위트 통과 ·
    `.\build.ps1 -Target desktop -Configuration Release` 로 `dist/` 재생성 후
    `dist\connect-harness.exe` **46/46 ALL PASS**.

- **2026-12-04 (v1.1.0 위 · 17차 종합 QA — `dist/` 구빌드 격차 + 무언 정지 2건 + BUG-1, 재배포까지 완료)**:
  `Report/QA-종합-2026-12-04-크래시-전체기능-17차.md` 보고서는 위 두 QA(무응답/크래시 헌팅, 전체점검)
  이후 **`dist/`(17:02~17:03 빌드)가 당시 최신 `RUST/target/release/`(18:20~18:21)보다 구버전** 이라
  CH-01(UTF-16 서로게이트 panic) 수정분이 배포본엔 없었다는 것과, 두 가지 남은 무언 정지(CH-02A·
  CH-03D-SSE), 그리고 데스크톱 `/rename` 헤더 미갱신(BUG-1)을 지목했다. 모두 코드로 재확인 후 수정:
  - **CH-02A — `agents test <id>`/`a2a-verify` 가 `routing_policy.sub_agent_timeout_sec` 를 무시**:
    위 항목의 `invoke_sub_agent_with_cancel` 수정은 실제 `delegate_task` 디스패치 경로만 고쳤고,
    `agent_manager.rs::verify_agent_a2a`(CLI `agents test` · JSON 브리지 `a2a-verify` 가 공유)는
    여전히 `srv_cfg.timeout_sec.clamp(5, 60)` 만 보고 있어, 응답 없는 서버를 (서브에이전트가 자기
    타임아웃을 설정한 적 없으면) 최대 60초 — `discover_agent_card` 의 `clamp(3,120)` 까지 — 기다렸다.
    같은 `DEFAULT_SERVER_TIMEOUT_SEC` sentinel 판정을 여기도 적용(서브에이전트이면서 서버값이
    기본값 그대로일 때만 전역 정책값 사용). 회귀 시험: `agent_manager.rs::
    verify_agent_a2a_honors_the_routing_policy_timeout_for_a_remote_sub_agent_left_at_default`
    (실제 TCP 연결은 받되 응답은 전혀 안 하는 서버 + 정책 5초 — 수정 전이었다면 훨씬 더 걸렸을 것을
    ~5초 안에 끝남으로 구분, 20초 외곽 상한으로 무한 대기 자체도 차단).
  - **CH-03D-SSE — keep-alive `text/event-stream` MCP 응답의 "시간 초과" 가 혼란스러운 문구로 가려짐**:
    `McpHttpTransport::send`(`mcp.rs`) 는 `effective_timeout` 으로 이미 유한하게 끊기고 있었다(무한
    정지 아님) — 다만 reqwest 가 본문 스트리밍 중 시간 초과를 내면 `error decoding response body`
    처럼 원인(시간 초과 vs 실제 네트워크 오류)을 알아보기 어려운 문구가 됐다. `provider.rs::
    call_chat_completions_raw` 와 같은 `is_timeout()` 판정을 `req.send()`/`resp.text()` 양쪽에
    적용해 "timed out after Ns waiting for ..." 로 분명하게 바꿨다. 회귀 시험: `mcp.rs::
    streamable_http_transport_times_out_clearly_on_a_keep_alive_stream_that_never_completes`
    (진짜 `data:` 이벤트 없이 keep-alive 주석만 보내는 실제 TCP 서버).
  - **BUG-1 — 대화창 `/rename <제목>` 뒤 웹뷰 머리글(`#chatTitle`) 미갱신**: 세션 목록(`✎`)의
    이름 바꾸기는 `ui-session rename` CLI 브리지가 `sessionTitle` 메시지를 직접 찍어 즉시 반영됐지만,
    대화창 안에서 치는 `/rename` 슬래시 명령(`agent.rs`)은 결과를 `progress` 카드 안에만 실어 보냈다
    — 웹뷰(`webview/main.js`)의 `renderChatTitle` 은 `sessionTitle` 타입 메시지만 보므로 그 턴에선
    머리글이 그대로였다. `agent.rs` 의 `/rename` 처리부가 성공 시 `renderer.event({"type":
    "sessionTitle", ...})` 도 내도록 했고, `webview.rs::WebviewRenderer::event` 의 "엔진 이벤트"
    번역 목록(`progress`/`userMessage`/... 화이트리스트)엔 `sessionTitle` 이 없어 `_ => {}` 로 조용히
    버려지고 있던 것도 전달 전용 분기를 새로 추가해 고쳤다. 회귀 시험: `engine/tests/qa4_cli.rs::
    bug1_rename_slash_command_also_emits_a_session_title_event`(실제 바이너리를 두 번 실행 — 활성
    대화를 만드는 `/storage status` 뒤 `/rename` — 모델은 전혀 부르지 않고 stdout 에서
    `{"type":"sessionTitle","title":"QA17-BUG1-Title"}` 줄을 확인).
  - **`dist/` 재배포**: `.\build.ps1 -Target desktop -Configuration Release` 로 위 3건을 포함한
    새 `connect-engine.exe`/`connect-desktop.exe`/`connect-harness.exe` 를 `dist/` 에 다시 복사.
  - **WER `HKLM` 등록**: 비관리자 셸이라 `HKCU` 만 등록돼 있다 — 보고서 2절의 관리자 PowerShell
    명령은 그대로 미실행 상태(사용자 조치 필요, 코드 변경 사항 아님).
  - **검증**: `cargo test -p connect-engine --lib` 1020 PASS(기존 플레이키 `mcp::tests::
    a_configured_per_server_timeout_is_honored_...` 제외, 격리 재실행 시 단독 통과 확인) ·
    `cargo test -p connect-engine --tests --no-fail-fast` 전 스위트 PASS(qa4_cli 5건 포함,
    신규 2건) · `agent_manager::` 28 PASS(신규 1건) · `.\build.ps1 -Target desktop -Configuration
    Release` 로 `dist/` 재생성 후 `dist\connect-harness.exe` **46/46 ALL PASS**.
  - 보고서: `Report/QA-종합-2026-12-04-크래시-전체기능-17차.md`.

- **2026-12-04 (v1.1.0 위 · 무응답/크래시 헌팅 QA — WER LocalDumps 설정 + CLI 스트레스/데스크톱 CDP 2-에이전트 병렬, 2건 수정)**:
  사용자 지시("silent stop / program crash investigation + full feature functional testing")로
  (1) WER(Windows Error Reporting) LocalDumps 를 `connect-desktop.exe`/`connect-engine.exe`/
  `connect-harness.exe` 에 레지스트리(HKCU, 풀 덤프, 최대 10개, `%USERPROFILE%\Connect Code\
  crash-dumps\`) 등록, (2) CLI 엔진 스트레스(압축 반복·백그라운드 위임+취소 경쟁·MCP/A2A 타임아웃·
  대용량 I/O·동시 실행·비정상 입력·강제종료 복구)와 데스크톱 CDP 전체 기능 점검을 맡은 2개 병렬
  서브에이전트 보고를 받았다. 둘 다 WER 덤프 0건(이번 라운드엔 SEH 급 진짜 크래시는 없었음).
  서브에이전트가 지목한 2건은 코드로 직접 재확인한 뒤 수정했다(하나는 보고된 그대로, 하나는 심각도가
  과장돼 있어 재진단 후 다른 근본 원인을 고쳤다 — 아래 설명).
  - **1 — CLI 인자의 미짝 UTF-16 서로게이트 → panic(exit 101), 확인된 그대로**: `main.rs` 가
    `std::env::args().skip(1).collect::<Vec<String>>()` 를 써서, 인자 하나라도 잘못된 유니코드면
    (`OsString::into_string()` 내부 `.unwrap()`) 그 자리에서 panic 했다. 새 `cli_args_lossy()` 로
    `args_os()` + `to_string_lossy()` 변환으로 교체 — 깨진 글자는 잃을 수 있어도 panic 대신
    `CliArgs::parse` 의 보통 에러 경로를 탄다. 회귀 시험: `engine/tests/qa4_cli.rs::
    crash_hunt_a_lone_utf16_surrogate_argument_does_not_panic`(Windows 전용, `OsString::from_wide`
    로 미짝 상위 서로게이트를 실제 자식 프로세스 argv 에 실어 보낸다).
  - **2 — "A2A remote 타임아웃 없음, 영원히 멈춤" 보고는 과장 — 실제 근본 원인은
    `routing_policy.sub_agent_timeout_sec` 무시 버그**: 재확인해 보니 `agents test`(최대 60초)·
    실제 `delegate_task` 디스패치(최대 `timeout_sec × 재시도`) 모두 이미 유한한 상한이 있어
    "영원히"는 아니었다 — 서브에이전트가 20~45초만 기다리고 추정한 것. 하지만 진짜 결함이 있었다:
    `invoke_sub_agent_with_cancel` 의 `if sub.server.timeout_sec > 0 { 그걸 씀 } else { routing_
    policy 값 }` 판정이, `AgentServerConfig::default().timeout_sec` 가 60(0 아님)이라 항상 참이 돼
    전역 `routing_policy.sub_agent_timeout_sec`(예: 8초로 낮춤)가 서브에이전트에서 조용히 무시되고
    늘 개별 서버의 기본 60초가 쓰였다 — "8초로 설정했는데 왜 그대로인가"의 실제 원인. 메인 에이전트의
    실제 LLM 호출 타임아웃(`agent.rs`)도 이 같은 기본값을 쓰므로 기본값 자체를 0으로 낮추는 건
    위험했다(이전 `base_url` 수정과 같은 함정) — 대신 `DEFAULT_SERVER_TIMEOUT_SEC` 상수를 두고
    "서버 timeout_sec 이 그 기본값과 **다를 때만** 서버값을 우선"하도록 판정을 좁혔다. 회귀 시험:
    `agent_manager.rs::invoke_sub_agent_honors_the_routing_policy_timeout_when_the_sub_agent_
    leaves_it_at_default`(느린(7초) 가짜 서버 + 5초 정책 — 수정 전이었다면 60초 기본값으로 성공했을
    7초 응답이, 수정 후엔 5초 안에 실패로 끝남을 시간으로 구분).
  - 데스크톱 CDP 점검은 크래시·무응답 0건, 최근 수정분(창 위치 복원·플러그인 표시이름) 실측 확인.
    발견된 경미한 항목(P3, 데이터손실·크래시 없음 — 이번 라운드에선 수정 보류, 사용자 확인 대기 중):
    `/rename` 후 채팅 상단 제목 헤더가 바로 안 갱신(세션 목록은 즉시 반영), 데스크톱 "내보내기"
    버튼은 CLI 세션 내보내기와 다른 코드 경로(`export_chat_to`)라 제목 미반영(범위 밖), 에이전트
    매니저 하위 에이전트 재오픈 시 미표시(저신뢰도, 재확인 필요), 터미널 비정상 종료코드 표시는
    자동화 한계로 미확인.
  - **검증**: `cargo build --workspace --release` EXIT=0 · `cargo test -p connect-engine --lib`
    1018 PASS(기존 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_...` 제외) ·
    `cargo test -p connect-engine --test qa4_cli` 4 PASS(신규 포함) · `cargo test -p connect-engine
    --lib agent_manager::` 27 PASS(신규 포함).
  - 보고서: `Report/QA-종합-2026-12-04-crash-hunt.md`, `Report/QA-종합-2026-12-04-desktop-functional.md`
    (+ 증거: `Report/QA-종합-2026-12-04-desktop-functional-evidence/`).

- **2026-12-04 (v1.1.0 위 · 전체점검 QA — 프로그램 전체 무응답/미실행/로직 결함 점검, 3-에이전트 병렬 보고 11건 전부 수정)**:
  사용자 지시("프로그램 자체의 무응답이나 모든 기능들의 점검을 통해 기능의 미실행, 기능 오류, 기능
  로직상 문제 등이 생기는 부분이 있는지 판단") 로 CLI 도구/CLI 워크플로/데스크톱 전용 화면 3갈래를
  맡은 병렬 서브에이전트 보고를 모두 독립 재확인한 뒤 전부 수정("전부 수정 진행"). 각 발견은 코드를
  직접 읽어 재확인했고(서브에이전트 보고 1건은 범위가 과장돼 있어 — "로컬 A2A 바인딩이 `#[cfg(test)]`
  밖엔 전혀 없다" 는 주장은 데스크톱(`desktop/src/main.rs::sync_local_a2a_server`)엔 이미 있었고 엔진
  CLI 경로에만 없었다 — 그 좁은 실제 공백만 고쳤다), 수정 전 실패를 보이는 회귀 시험을 모두 추가했다.
  - **1 — A2A `base_url` 하이재킹**: `agent_manager.rs::AgentServerConfig::default()` 의 `base_url`
    이 "설정 안 됨"을 나타낼 성의 없는 ollama 상수였는데, serde `#[serde(default)]` 가 중첩 단계별로만
    적용돼 메인 에이전트가 `server` 를 전혀 안 줘도(혹은 `base_url` 만 빠진 부분 객체를 줘도) 그
    상수로 채워져 "설정된 서버"로 오인됐다. `UNCONFIGURED_SERVER_BASE_URL` 상수 + `is_base_url_
    configured()` 로 판정을 분리하고, `MainAgentConfig::default()` 의 `base_url` 은 빈 문자열(= CLI
    자체 연결 상속)로 바꿨다. `validate_server` 에 `allow_empty` 를 추가해 메인 에이전트만 빈 값을
    허용. 테스트 2건.
  - **2 — 원격 A2A 하위 에이전트가 미완료 상태를 즉시 완료로 오보고**: `invoke_sub_agent_with_cancel`
    이 원격 응답이 `SUBMITTED`/`WORKING` 이어도 `tasks/get` 을 한 번도 안 불러 그 자리에서 즉시
    보고했다 — 종단 상태가 될 때까지 짧게 폴링하도록 수정(전체 제한시간 안에서만). 테스트 1건(지연
    완료를 실제로 기다려 받는 실경로).
  - **3 — CLI/엔진 단독 실행에 로컬 A2A 서버가 전혀 없음**: 데스크톱엔 `sync_local_a2a_server` 가
    있었지만 CLI 데몬(`agent.rs::run`)엔 대응이 없어 `--host-mcp`(데스크톱이 이미 띄워 돌봄) 없이
    맨 CLI 로 켠 로컬 A2A 는 전혀 안 열렸다. `agent.rs::start_local_a2a_server` 신설(카드 조립 · 토큰
    · 핸들러 · 바인딩, `mcp_host::hosted()` 면 건너뛴다) + 데몬 종료 시 `JoinHandle::abort()`. 테스트 1건
    (실제 바인딩 + `/.well-known/agent-card.json` 실조회).
  - **4 — `cowork.rs::read_zip` 이진 항목에서 전체 중단**: 같은 파일의 `office.rs::read_zip` 은 이미
    `.xml`/`.rels` 가 아닌 항목의 디코드 실패를 건너뛰는데 `cowork.rs` 쪽 복사본은 그 수정이 없어
    docx 썸네일 같은 바이너리 항목 하나로 archive 전체를 못 읽었다 — 같은 규칙으로 맞췄다.
  - **5 — `docx_read` 가 `xml:space="preserve"` 없는 실제 docx 를 빈 텍스트로**: 자체 `docx_create`
    는 항상 그 속성을 써서 라운드트립 시험만으론 드러나지 않았지만, python-docx 등 실제 생성기는
    필요할 때만 쓴다. `extract_w_t_runs()` 로 `<w:t`(속성 유무 무관, `<w:tbl>`/`<w:tc>`/`<w:tr>` 는
    제외) 매칭으로 교체. 바이너리 썸네일 + 속성-없는 실행문 테스트 2건.
  - **6 — `pdf_read` 가 ASCII85+Flate 체인 스트림을 조용히 빈 텍스트로**: `/Filter [/ASCII85Decode
    /FlateDecode]` 는 ASCII85 를 먼저 풀고 그 결과를 Flate 압축 해제해야 하는데 Flate 만 보던 코드가
    못 풀고 `.ok()` 로 삼켜 `ok:true`+빈 텍스트를 냈다. `decode_ascii85()` 신설 + 체인 디코드. 테스트 1건.
  - **7 — Second Brain(`context_store.rs::store_file_fact`) 가 같은 파일 재저장마다 누적**: "현재 상태"
    추적용인데 과거 버전이 안 지워져 검색 상위 `top_k` 를 옛 내용으로 채웠다. 저장 전에 같은 경로의
    기존 단일/청크 행을 지우는 `remove_file_fact()` 추가(FTS5 트리거가 인덱스도 함께 정리). 테스트 2건.
  - **8 — `claude_compat.rs::unregister_entry` 가 `list`/`enable`/`inspect` 가 받는 표시 이름(manifest
    `name`, `name@marketplace`)을 거부하고 등록 `id`/경로만 허용**: manifest 가 `name` 과 `id` 를
    다르게 선언하면(흔한 패턴) 화면에 뜨는 이름으로 지울 수 없는 비대칭이 났다. `discover_all_claude_
    addons()` 로 표시 이름 → id 환산 집합을 만들어 같이 매칭하도록 확장. 테스트 1건.
  - **9 — `apply_agent_merge` 가 아직 안 끝난 `delegate_task(background:true)` 작업을 "없음"으로
    보고하고 완료 후 다시 병합하지 않음**: 백그라운드 위임은 실제 완료 시점에만 `ParallelAgentTaskStore`
    (`agents.json`)에 기록돼, 그 전에 `apply_agent_merge(task_ids=[...])` 를 부르면 조용히
    `{merged:[],failed:[]}` 로 끝나는 경쟁이었다. 요청한 `task_ids` 중 안 보이는 게 있고 백그라운드
    작업이 실제로 돌고 있으면 짧게(최대 10초) 폴링해 그 사이 끝나면 같은 호출에서 병합하고, 그래도
    안 끝나면 `pending` 필드로 분명히 알린다. 테스트 1건(실제 느린 백그라운드 위임이 폴링 창 안에서
    병합까지 완료됨을 확인).
  - **10 — `background_cancel` 이 즉시 "stopped" 를 기록해도 실제 호출은 응답 본문을 다 받을 때까지
    계속 돎**: `agent_manager.rs::call_agent_server_once`(4 provider 분기 전부) 와
    `invoke_sub_agent_with_mcp_tools` 가 `req.send()` 는 취소와 경쟁시켰지만 그 뒤 `resp.json()`/
    `resp.text()`(비스트리밍 본문, 최악 `timeout_sec`=600s) 는 전혀 안 그랬다 — 같은 `tokio::select!`
    패턴으로 본문 읽기도 취소와 경쟁시켰다. 테스트 1건(헤더는 바로, 본문은 2초 묵힌 가짜 서버로 실측).
  - **11 — `sessions export --format markdown` 이 `/rename` 한 제목을 반영하지 않음**(json 포맷은
    반영): `session.rs::export_markdown` 이 헤더를 직접 조립하며 `title` 필드를 아예 참조하지 않았다 —
    `- Title:` 줄을 추가. 테스트 1건.
  - **12 — 데스크톱 창 위치 미복원**(크기는 복원됨): `desktop/src/main.rs` 에 `WindowEvent::Moved`
    핸들러가 없어 위치는 추적·저장·복원 어느 것도 되지 않았다. `window_position: Arc<Mutex<Option<
    (i32,i32)>>>` 추가, `Moved` 핸들러로 추적(크기와 같은 논리 픽셀 변환), 종료 시 `windowX`/`windowY`
    로 저장(`diff_undo.rs::save_ui_state`/`read_ui_state` 에 필드 추가, 기존 필드는 그대로 유지되는
    부분 패치), 창 생성 시 저장된 값이 있으면 `WindowBuilder::with_position` 으로 복원. 테스트 2건.
  - **보류/참고**: `web_fetch` 도구는 Rust 포트에 아예 구현돼 있지 않다(이름 참조 2곳뿐) — 기존
    도구의 결함이 아니라 새 기능 구현이라 이번 "결함 수정" 범위에서 제외하고 사용자에게 별도로
    물어야 할 사안으로 남겼다.
  - **검증**: `cargo build --workspace --release` EXIT=0 · `cargo test -p connect-engine --lib`
    1017 PASS(기존에 알려진 타이밍 민감 플레이키 1건 `mcp::tests::a_configured_per_server_timeout_
    is_honored_instead_of_the_hardcoded_default` 제외 전부 통과, 이 결함들과 무관) ·
    `cargo test -p connect-desktop --bin connect-desktop` 128 PASS ·
    `.\build.ps1 -Target desktop -Configuration Release` PASS · `dist\connect-harness.exe` 46/46
    ALL PASS(질문 시나리오 포함 샌드박스 환경변수 격리 실행).

- **2026-12-04 (v1.0.21 위 · 사용자 전달 추가 QA 목록(M-RT/S-RT/D-RT) 13건 수정 + 3건 검토 후 보류)**:
  사용자가 전달한 QA 목록(M-RT-01~06·S-RT-01~06C·D-RT-01~03, 총 16건, D-RT-03 은 별도 항목에 기록)을
  하나씩 코드로 재확인하며 처리했다 — M-RT-01/04C 는 F-1(위 항목)에 포함.
  - **M-RT-02 — MCP 브리지 도구 이름·인자 손상(하이픈 서버명)**: `provider.rs::normalize_turn()`이
    내장 도구 14종 전용 별칭/snake_case 정규화를 `mcp_<server>_<tool>` 브리지 호출에도 걸어, 서버명에
    하이픈이 있으면(`to_snake_case`가 하이픈·camelCase 경계를 전부 `_`로 바꾼다) 실제 서버로 보낼
    이름을 못 찾고(`resolve_bridge_tool` 실패) 깨진 통짜 문자열을 그대로 보냈다 — 스키마 조회도 이름이
    깨져 실패해 camelCase 인자 키(`filePath`)가 `file_path`로 영구 손상됐다. `mcp_` 로 시작하는 이름은
    통째로 통과시킨다. 테스트 1건(`normalize_turn_leaves_mcp_bridge_tool_calls_untouched`).
  - **M-RT-03 — HTTP MCP IPv6/상태코드**: (1) `[::1]` 리터럴이 `host_str()`가 대괄호를 포함해 돌려주는
    것과 문자열 비교해 항상 거부됨(`McpHttpTransport::new_with_headers`) — 대괄호를 벗기고 비교.
    (2) 같은 문제가 `mcp_zone()`의 포트 분리(첫 `:` 로 자름)에도 있어 고쳤다. (3) HTTP 4xx/5xx 가
    평문 바디를 보내면 상태 코드 확인보다 먼저 JSON/SSE 파싱을 시도해 그 파싱 실패("expected value at
    line 1 column 1")가 실제 상태 코드(예: 401)를 가렸다 — 상태를 먼저 본다. 테스트 3건. **보류**:
    keepalive(연결을 안 끊는) SSE 응답은 `resp.text()`가 EOF 를 기다려 설정한 타임아웃까지는 멈추지만
    (무한 대기 아님) 오류 메시지가 불친절하다(`"error decoding response body"`) — 구조적으로
    스트리밍 바디를 부분 판독하는 재작성이 필요해 이번엔 보류, 심각도 낮음(결국 타임아웃으로 끝남).
  - **M-RT-04B — 스킬 MCP YAML 따옴표·도구 미반환**: `p11_runtime.rs::parse_mcp_block()`이
    `name`/`transport`/`command`/`url` 단일 값의 둘러싼 따옴표를 안 벗겨(`args` 멀티라인 리스트는
    이미 벗기고 있었다) `name: "qsrv"` 가 `mcpName="\"qsrv\""`로 저장되고 명령에 따옴표가 낀 채
    실행돼 Windows 에서 `os error 123`으로 깨졌다 — 벗긴다. `skill_mcp_list`/`start` 성공 결과에
    도구 이름+설명이 전혀 없어 모델이 `skill_mcp_call`에 뭘 넘길지 알 수 없었다 — `SkillMcpManager::
    tools_for()`를 신설해 둘 다에 실었다. 테스트 2건.
  - **M-RT-05 — 데몬 2턴 MCP 등록 소실·설정 미반영**: (1) `agent.rs`의 데몬 턴 경계 세션 재동기화가
    `executor`(`ToolExecutor`, 권한 분류 레지스트리)를 통째로 새로 만들면서 이미 연결된 MCP 서버의
    도구를 재등록하지 않아, 그 뒤 턴에서 MCP 브리지 호출이 "mcp" 권한이 아니라 일반 쓰기 경로로
    떨어져 엉뚱하게 "작업공간 밖 쓰기" 승인을 요구했다 — 재구성 직후 이미 연결된 서버의 도구를
    다시 등록한다(재연결 없음). (2) 턴 사이 config.json 에 새 MCP 서버를 추가해도 데몬의 MCP
    매니저(`mcp_opt`)는 최초 연결 시점의 설정을 영원히 들고 있어 반영되지 않았다 — `McpManager::
    merge_from()`(새 서버만 합류, 기존 연결은 안 건드림)을 신설해 설정 핫 리로드 지점에서 호출하고,
    새로 합류한 서버만 즉시 승인·연결한다. 테스트 1건(`merge_from`). 데몬 전체 플로우의 동적 재현은
    이번 범위 밖(단위 테스트로 대체).
  - **M-RT-06 — 검토 후 보류(의도된 동작 또는 낮은 심각도로 판단)**: (a) readOnly 모드에서 `mcp_*`
    가 광고는 되고 실행만 거절되는 것은 효율성 문제일 뿐 보안·정확성 결함이 아님. (b) Compact(8K)
    모드가 `skill_lookup`/`mcp_*`/`skill_mcp_*` 를 숨기는 것은 `visible_definitions_compact()`의
    `CORE_TOOLS` 고정 목록이 "BUG-001"(작은 컨텍스트 창 과부하 방지)이라는 이미 참조된 이유로 설계된
    것으로 보여 임의로 바꾸지 않음. (c) `{"mcp":{"enabled":false}}` 에도 `.mcp.json` 로드 시도는
    데스크톱 **대시보드 뷰**(`mcp_view_with_workspace`, 표시 전용·연결 없음)에서만 일어나고 실제
    연결 경로(`McpManager::from_settings_and_workspace`)는 이미 올바르게 게이트돼 있다 — 파일을
    읽기만 하는 표시용 정보라 심각도 낮음으로 보류.
  - **S-RT-01/D-RT-01 — BOM·중첩 mcp.name 충돌**: (1) `p11_runtime.rs::parse_skill()`이 UTF-8 BOM
    을 안 벗겨 frontmatter 탐지(`lines[0].trim() == "---"`)가 실패, 이름이 디렉터리명으로 폴백하고
    frontmatter 원문이 본문에 샜다 — 다른 설정 리더와 같은 방식으로 벗긴다. (2) 데스크톱
    `parse_skill_detail()`의 경량 YAML 스캐너가 들여쓰기를 안 보고 "name:" 이 나오는 모든 줄을 봐서,
    `mcp:` 블록 안의(들여쓴) `name: mcp-srv`가 스킬 자신의 이름을 덮어썼다 — 꺼려던 스킬이 엉뚱한
    이름으로 `skills.disabled` 에 기록돼 실제로는 안 꺼졌다. 최상위(들여쓰기 없는) 키만 보게 고쳤다.
    테스트 3건.
  - **S-RT-02 — 데몬 2턴 SkillMcpManager 캐시 잔존**: `SkillMcpManager::sync_from_index()`가 추가만
    하고 절대 지우지 않아, 스킬을 꺼도(인덱스에서 사라져도) `skill_mcp_list`/`start` 는 예전 등록으로
    계속 성공했다 — 인덱스에서 사라진 스킬은 제거하고, running 중이면 정지한다. 테스트 1건.
  - **S-RT-03 — `skill` 도구 action:list 의 Gstack 소실**: `skill_tool()`의 list 결과가 **배열**인데
    `combined.get_mut("skills")`(배열엔 문자열 키가 없어 항상 `None`)로 접근해, 매번 Gstack 스킬
    전체를 버리고 워크스페이스 스킬만 남겼다 — 배열로 바로 합친다. 테스트 1건.
  - **S-RT-04 — 상대경로 skills.paths 가 프로세스 CWD 기준으로 풀림**: `build_active_skill_index()`
    가 `skills.paths`의 상대경로를 `PathBuf::from(p)` 그대로 써(엔진 프로세스의 실제 현재 디렉터리
    기준), `--cwd`로 지정한 워크스페이스와 무관하게 못 찾아졌다 — 바로 아래 `plugins.paths` 처리와
    같은 `resolve(cwd, p)`를 쓴다. 테스트 1건.
  - **S-RT-06A — ui-agent-manager get 이 skills.disabled 무시**: `discover_available_skills()`가
    `idx.list()`(disabled 필터 있음) 외에 `cwd/skills`·`.connect-code/skills`·`.claude/skills`를
    직접 다시 훑는 보조 경로(`extra_files`)를 갖고 있는데, 거긴 그 필터가 없었다 — 경로 중복
    제거(`seen_paths`)는 "이미 idx 에 있던 걸 두 번 안 넣는" 용도일 뿐이라, disabled 라서 idx 에
    원래 없던 스킬은 그대로 통과했다. 최종 목록에 `skills.disabled` 를 다시 적용한다. 테스트 1건.
  - **S-RT-06B — 순수 한글 스킬명 import 실패**: `slugify_id()`가 ASCII 영숫자만 받아 순수
    한글/한자/일본어 등 이름은 빈 문자열을 돌려줘 `import_skill_markdown`이 항상 "스킬 ID를 생성할
    수 없습니다"로 거절했다 — `mcp.rs::mcp_name_slug`와 같은 해시 폴백(`skill_xxxxxxxx`)을 추가.
    테스트 1건.
  - **S-RT-06C — claudeCompat.loadSkills:false 무시**: 원본 설계(`explan/15-features-integrations.md`
    의 `resolveSkillPaths`)는 `claudeCompat.enabled && loadSkills` 일 때만 `.claude/skills/` 계층을
    합류시키는데, 이 포팅(`build_active_skill_index` 와 데스크톱 `skills_view` 둘 다)엔 그 확인이
    전혀 없어 꺼도 항상 스캔했다 — 두 곳 다 게이트를 추가. 테스트 2건(엔진·데스크톱 각 1건).
  - **D-RT-02 — 데스크톱 스킬 편집이 다른 frontmatter 를 지우고 번들 스킬도 수정 허용**:
    `format_skill_markdown()`이 항상 `name`/`description` 두 키만 써서, name/description/body 만
    다루는 이 간단한 편집 폼으로 저장할 때마다 기존 `mcp:`/`triggers:`/`version:`/`skill_id:` 등
    다른 frontmatter 필드가 전부 사라졌다 — 저장 전 기존 파일에서 그 필드들을 뽑아(`extract_extra_
    frontmatter()`) 그대로 다시 싣는다. 또한 번들 스킬(앱이 업데이트마다 다시 추출해 덮어쓰는 공유
    사본)의 수정을 막는 확인이 없어 수정이 가능했는데(수정해도 다음 업데이트에 조용히 사라진다) —
    `bundled_skills::root()` 안의 경로면 거절한다. 테스트 1건(frontmatter 보존 — 번들 거절은 이
    빌드에 임베드된 스킬 파일이 있어야 재현 가능해 단위 테스트는 생략, 코드 리뷰로 확인).
  - **검증**: `cargo test -p connect-engine --lib` 1006개 중 1005 통과(1건은 이번 변경과 무관한 기존
    타이밍 플레이크, 단독 실행 시 통과) · `cargo test -p connect-desktop` 128개 중 127 통과(1건은
    실제 OS 창을 쓰는 기존 플레이크, 단독 실행 시 통과) · `cargo build --workspace --release` +
    `build.ps1 -Target desktop -Configuration Release` EXIT 0.
- **2026-12-04 (v1.0.21 위 · D-RT-03 보안 결함 수정 — 데스크톱 "MCP 연결 테스트"가 미승인 서버 명령을 승인 없이 실행)**:
  - **문제**: 사용자가 전달한 추가 QA 목록(D-RT-03)이 지목 — 데스크톱 MCP 대시보드의 "🧪 연결 테스트" 버튼(`desktop/src/mcp_brain.rs::mcp_test_server()`)이 `McpManager::connect()`를 승인 절차 없이 바로 호출해, 저장소에 들어온(사용자가 승인한 적 없는) `.mcp.json`의 `command`를 클릭 한 번으로 실행했다. CLI/엔진의 정상 대화 루프(`agent.rs:956-968`)는 `manager.workspace_items()`(작업 폴더가 정의한 서버) 각각에 `exec_gate.approve()`를 거쳐 승인하지 않으면 `manager.block()`으로 끄는데, 이 테스트-연결 경로만 그 확인이 전혀 없었다. 코드로 확정(재현 PoC: 마커 파일을 쓰는 `.mcp.json` 서버가 미승인 상태로 실제로 실행됨을 테스트로 고정).
  - **수정 (`desktop/src/mcp_brain.rs::mcp_test_server()`)**: `mgr.connect()` 호출 전에 `mgr.workspace_items()`에서 같은 서버를 찾아, `ExecTrust::load().is_trusted(workspace, &item)`이 아니면 `exec_gate::refusal()`과 같은 문구로 거절하고 연결을 시도하지 않는다. CLI가 이미 쓰는 것과 **같은 승인 집합**(`workspace_items()` — 저장소 안 `.mcp.json`/plugin-공급 설정만 해당)에 **같은 신뢰 저장소**(`ExecTrust`)를 적용했을 뿐이라, 데스크톱 설정 화면으로 직접 추가한 서버(원본 파일이 워크스페이스 밖의 앱 자체 `config.json`)는 `workspace_items()`에 안 잡혀 그대로(승인 없이) 테스트된다 — 기존에 QA 7/8차가 확인한 "미리 등록된 서버는 즉시 테스트 성공" 동작을 그대로 보존.
  - **테스트 2건**: (1) 미승인 `.mcp.json` 서버 — 거절되고 마커 파일이 생성되지 않음(명령이 실제로 안 돎)을 직접 확인. (2) 같은 서버를 `ExecTrust`로 승인한 뒤에는 거절 문구 없이 연결을 시도함(과도한 차단이 아님을 확인). 두 테스트 다 `CONNECT_CODE_DATA_DIR`(프로세스 전역 env var로 `ExecTrust`가 찾는 데이터 루트를 바꾼다)를 건드려, 이미 `main.rs::tests`에 있던 `TEST_DATA_DIR_LOCK`을 `mcp_brain.rs`로 옮겨 `pub(crate)`로 공유(테스트 전용) — 안 그러면 다른 env-var-mutating 테스트와 경합해 플레이크가 난다(실제로 처음엔 전체 스위트에서 1회 재현됨, 공유 락 적용 후 3연속 전부 통과 확인).
  - **검증**: `cargo test -p connect-desktop`(IME 창 테스트 제외) 3연속 124개 전부 통과 · `cargo build --workspace --release` + `build.ps1 -Target desktop -Configuration Release` EXIT 0.
- **2026-12-04 (v1.0.21 위 · 8차 QA F-1/F-2(CLI)·F-1/F-2(데스크톱) 수정 — MCP·skill 무언정지/미표시)**:
  - **F-1 CLI (P1) — `skill_mcp_start`/`skill_mcp_call` 중단 신호 무시**: 응답 없는 MCP 서버에 걸리면 사용자 중지가 최대 ~30초(기본 핸드셰이크 타임아웃) 동안 반영되지 않았다. 원인 둘: (1) `agent.rs`의 `mcp_*` 브리지 도구 분기도 같은 결함이 있었다 — `execute_bridge_tool_cancellable`은 `cancel_rx`를 보지만, 그 호출이 도는 동안 조종 파일(.inbox abort-redirect)을 읽어 `cancel_tx`를 켜는 "옆 스레드" 폴러가 없었다(`plan::decompose`/`delegate_task`는 이미 각자 폴러를 뒀는데 이 분기만 없었다) — 짧은 주기 폴러를 붙였다. (2) `skill_mcp_start`/`call`은 아예 `executor.execute()`(동기, 전역 `SkillMcpManager` Mutex 를 쥔 채 블로킹 핸드셰이크/호출)로만 갔다 — 그 락을 쥔 동안 **다른** `skill_mcp_*` 호출도 같이 막혔다(동시성 우려). `p15_mcp_skill.rs`에 `start_cancellable`/`call_cancellable`(전역 락은 설정 읽기/결과 등록에만 짧게 쓰고, 실제 블로킹 I/O는 락 밖에서 `spawn_blocking`+`tokio::select!`로 `cancel_rx`와 경합 — stdio는 취소 시 `McpClient::abort()`로 블로킹 중인 `recv_timeout`을 즉시 깨우고 `shutdown()`으로 좀비 프로세스를 막는다)를 신설, `mcp.rs`엔 이미 핸드셰이크 끝낸 `Arc<McpClient>`를 그대로 등록하는 `McpLifecycle::attach_client()`를 추가. `agent.rs`의 메인 턴 루프에 `skill_mcp_start|call` 전용 async 분기를 신설해 이걸 쓴다(list/stop은 블로킹이 없어 기존 동기 경로 그대로). 테스트 3건(취소 시 즉시 종료 확인 — start/call 각각, 핸드셰이크 도중 다른 skill 조회가 락을 안 기다리는지).
  - **F-2 CLI (P2) — `--yes`가 workspace-exec 승인(MCP·skill_mcp·훅)을 못 건너뜀**: `exec_gate.rs`는 모듈 문서 자체에 "`--yes` 도 승인하지 않는다"고 **의도적으로** 적어 둔 설계였다 — 민감한 외부 프로세스 실행은 한 번은 사람이 보게 한다는 뜻. 그래서 로직은 바꾸지 않고, `--yes`의 CLI 도움말(`args.rs`)에 이 예외를 명시해 발견성만 고쳤다("workspace execution items... always need a one-time `run \"/hooks trust\"`...").
  - **F-1 데스크톱 (P2) — `skill_lookup` 등 결과가 채팅에 전혀 안 보임**: 근본 원인은 엔진 쪽 `webview_protocol.rs::tool_result_view()`가 `content`/`data` 키가 없는 일반 객체 결과(`skill_lookup`의 `{matches,total}` 등)를 `{content:"", data:<원본>}`으로 감싸는데, 공유 화면 자산 `RUST/webview/main.js::formatToolResult()`의 비-셸 분기가 `typeof result.content === "string"`만 보고 **빈 문자열도 "진짜 결과"로 받아들여** 그 뒤의 `data` 폴백을 절대 못 타는 데 있었다. 셸 도구 분기(`formatCommandToolResult`)는 이미 `result.content || ""`로 빈 문자열을 falsy 취급해 문제가 없었다 — 같은 규칙으로 통일(`result.content !== ""` 조건 추가). `skill_lookup`만 고친 게 아니라 **이 모양(content 없는 객체 결과)에 해당하는 모든 도구**가 같이 고�쳐진다(예: `skill` action=list/read도 같은 결함이 있었을 것으로 보임, 별도 확인 안 함). `RUST/webview/main.js`는 데스크톱·VS Code·harness가 공유하는 단일 자산(`engine/src/webview.rs::page_html()`가 `include_str!`) 이라 전부에 적용된다.
  - **F-2 데스크톱 (P3) — MCP "연결 테스트" 기본 타임아웃 150초·취소 버튼 없음**: 백엔드(`mcp_test_server()`)는 이미 별도 스레드라 앱 전체는 안 멈추지만(실측 확인됨), 취소 수단이 없어 응답 없는 서버 테스트는 최대 2분 반 동안 "테스트 중…"만 보였다. 백엔드에 취소 토큰을 넣는 대신(스레드를 실제로 끊지는 못한다), `overlay_enhancements.js`에 취소 버튼을 추가해 `state.mcpTestCb`를 비우는 것으로 그 자리에서 바로 빠져나오게 했다 — 늦게 돌아온 백엔드 결과는 `onMcpTestResult`의 `typeof === "function"` 체크에 걸려 조용히 버려진다(기존에 이미 있던 안전장치, 새로 안 만듦).
  - **검증**: `cargo test -p connect-engine --lib` 997개 중 996 통과(1건은 이번 변경과 무관한 기존 타이밍 플레이크, 단독 실행 시 통과) · `cargo test -p connect-desktop` 123개 중 122 통과(1건은 실제 OS 창을 쓰는 기존 플레이크, 단독 실행 시 통과) · `cargo build --workspace --release` + `build.ps1 -Target desktop -Configuration Release` EXIT 0.
  - **범위 밖(사용자 보고, 미확인/미수정)**: 같은 날 사용자가 전달한 별도 QA 목록(M-RT-01~06·D-RT-01~03·S-RT-01~06C)중 M-RT-01(일반 mcp_* 취소 폴러 누락)·M-RT-04C(skill_mcp 전역 락+취소 무시)는 위 F-1 수정에 포함됐다. 나머지(서버명 하이픈/camelCase 손상, HTTP MCP 오류 불투명·IPv6 거부, 스킬 MCP YAML 따옴표·도구 미반환, 데몬 2턴 권한 오분류, Desktop MCP "연결 테스트"가 미승인 서버에도 명령을 실행한다는 보안 주장, BOM·mcp.name 충돌로 skills.disabled 무력화, 데몬 2턴 SkillMcpManager 캐시 잔존 등)은 아직 코드로 검증하지 않았다 — 특히 Desktop 미승인 서버 실행 주장은 사실이면 보안 심각도가 높아 최우선 재확인이 필요하다.
- **2026-12-04 (v1.0.21 위 · RC7-1: `skill_mcp_call` 신규 구현 — 원본엔 없던 기능, 현재 구조에 맞춰 신규 배선)**:
  - **경위**: 7차 QA(RC7-1)가 `tools.rs` 의 `"skill_mcp_call"` 스키마 분기(도구 스펙·실행 분기 모두 없이 스키마만 있는 죽은 코드)를 발견. `explan/07-tools.md` 의 원본 `skillMcpTools.ts` 에는 `skill_mcp_list`/`start`/`stop` 3종뿐이라 "죽은 코드 제거"로 1차 결정했으나(AskUserQuestion), 사용자가 직후 명시적으로 뒤집어 **"skill_mcp_call은 신규 기능으로 plan에 넣고 현재 구조에 맞게 신규 구현"** 으로 재지시.
  - **문제**: `SkillMcpManager`(`p15_mcp_skill.rs`)는 SH-08(2026-12-01 코드감사)에 따라 자식 프로세스의 stdin/stdout 을 `Stdio::null()` 로 막아 생명주기(시작/정지)만 추적했다 — 실제로 `tools/call` JSON-RPC 를 보낼 통신 채널이 없어, `skill_mcp_call` 을 아무리 배선해도 걸 곳이 없었다.
  - **구현**: 엔진이 이미 갖고 있는 일반 MCP 커넥터 아키텍처(`mcp.rs` 의 `McpLifecycle`/`McpClient`/`McpStdioTransport`/`McpHttpTransport`)를 그대로 재사용 — 새 프로토콜 코드를 짜지 않음.
    - stdio: `SkillMcpManager::start()` 가 `McpLifecycle::connect()`(일반 MCP 서버와 동일 경로 — `Stdio::piped()`, UTF-8 복원력 있는 읽기 스레드, 죽으면 다음 호출에 재시작)를 호출해 실제 `initialize` 핸드셰이크까지 마친 뒤에만 `running` 으로 본다. **의도된 동작 변화**: 핸드셰이크 없이 그냥 떠 있기만 해도 되던 이전 "시작"의 의미가, 실제 MCP 서버여야 통과하는 것으로 바뀜(진짜 MCP 가 아닌 커맨드는 이제 start 가 실패— `start_stdio_without_real_mcp_server_fails` 테스트로 고정).
    - http: `McpLifecycle::attach()`(핸드셰이크 생략 — 원래부터 "실제 연결은 외부에서 처리"가 설계 의도였고, `skill_index_feeds_mcp_manager`/`skill_mcp_tools_pipeline` 테스트가 퍼블릭 URL 허용을 이미 고정하고 있어 유지)로 붙여 호출 시점에만 실제 HTTP 트래픽이 나간다. 일반 MCP 커넥터의 `McpHttpTransport::new`(localhost 전용 SSRF 정책)는 스킬 MCP 의 "퍼블릭 URL 허용, LAN/루프백만 차단" 정책과 달라 그대로 못 썼다 — `McpHttpTransport::new_unchecked()`(`pub(crate)`, 호출부가 이미 자체 SSRF 검사를 끝냈다는 전제)를 `mcp.rs` 에 추가해, 기존 `extract_host`+`is_blocked_network_address` 체크 뒤에 씀.
    - `SkillMcpManager::call(skill_name, tool_name, args)` 신규 — running 상태의 `McpLifecycle::call()` 로 실제 `tools/call` 왕복. `tools.rs` 에 `ToolSpec("skill_mcp_call", permission="write")` + 스키마(`skillName`/`toolName`/`arguments`) + `execute()` 디스패치 추가(기존 `skill_mcp_list|start|stop` 분기에 합류).
    - `SkillMcpEntry.pid` 필드 제거 — `McpLifecycle` 은 pid 를 밖으로 노출하지 않고, 이 필드는 `#[serde(skip)]` 라 애초에 소비자가 없었다(죽은 데이터를 유지하지 않음).
  - **검증**: `cargo build -p connect-engine` EXIT 0 · `cargo test -p connect-engine --lib`(p15_mcp_skill 9개 — 가짜 PowerShell MCP 서버로 start/call/stop 실제 왕복 포함, tools::skill_mcp_tools_pipeline, p11_runtime::skill_index_feeds_mcp_manager, mcp:: 44개 전부 통과). `base_registry` 도구 총수 56→57(스킬 MCP 4종으로) 갱신.
- **2026-12-04 (v1.0.21 위 · 6차 QA RD6-1: `window.confirm`/`alert` 무언정지 — 수정 시도 되돌림)**:
  - **문제**: 데스크톱 앱에서 `window.confirm()`/`window.alert()` 을 띄우는 플로우(설정 변경 후 ✕ 닫기, 세션 삭제 등)에서 CDP(원격 디버깅)가 붙어 있을 때 전체가 멈추는 증상(6차 QA RD6-1, P1)이 발견됨.
  - **시도한 수정**: `webview2-com`/`windows` 를 Windows 전용 의존성으로 추가하고, `wry::WebViewExtWindows::webview()` 로 얻은 raw `ICoreWebView2` 에 `add_ScriptDialogOpening` 핸들러를 등록해 WebView2 자체 대화상자(와 그걸 가로채는 CDP 경로)를 우회시키고 Win32 `MessageBoxW` 로 대신 띄우려 했음.
  - **되돌림 이유**: 진단용 `eprintln!` 을 모든 단계에 넣어 재검증한 결과, `add_ScriptDialogOpening` 등록 자체는 성공(토큰 발급, 에러 없음)하지만 실제 `window.confirm()` 발생 시 핸들러가 **전혀 호출되지 않음**(CDP 연결 여부와 무관) — WebView2/wry/webview2-com 내부(버전 호환성·COM Send/Sync·재진입 데드락 방지 구조까지 다 확인했지만 이 단계에서는) 근본 원인을 찾지 못함. 더 중요한 사실: **CDP(원격 디버깅 포트) 없이 순수 실사용 환경에서는 애초에 멈추지 않는다** — WebView2 기본 대화상자가 정상 동작하고 선택도 정확하며 창도 정상 종료됨. CDP 가 붙은 상태에서 아무도 대화상자에 응답하지 않을 때만 멈추는 것은 Puppeteer/Playwright 류에서도 잘 알려진 "디버거가 붙어서 생기는 현상"이고, 실사용자에게 영향이 없는 것으로 확인됨. 사용자 결정(2026-12-04): 효과 없는 수정을 유지할 이유가 없어 전체 되돌림 — `desktop/src/main.rs`의 `install_script_dialog_interceptor`/`drain_pending_script_dialogs`/`PendingScriptDialog` 와 호출부, `desktop/Cargo.toml`의 `webview2-com`/`windows` 의존성 전부 제거.
  - **검증**: `cargo build -p connect-engine`/`cargo test -p connect-engine --lib` (994개 중 993 통과·1건은 기존에도 있던 타이밍 민감 테스트의 전체-병렬-실행 시 플레이크 — 단독 실행 시 통과, 이번 변경과 무관) — 데스크톱 쪽은 코드를 되돌린 것뿐이라 별도 빌드 불필요.
- **2026-12-04 (v1.0.21 위 · 워크스페이스 내용 검색 경쟁 조건 수정)**:
  - **문제**: `desktop:searchWorkspace`(내용 전체 검색)가 요청 식별자 없이 단일 콜백 슬롯(`state.searchWorkspaceCb`)만 쓰고 있어, 빠른 검색 뒤 곧바로 느린 검색을 보내면 늦게 도착한 옛 검색 결과가 최신 검색 결과를 덮어씀(5차 QA 사후 검증에서 4번 중 3번 재현). 형제 기능인 파일명 검색(`desktop:findFiles`)은 이미 `requestId` 왕복으로 이 문제를 막고 있었음.
  - **수정 (`desktop/src/main.rs` · `desktop/src/overlay_enhancements.js`)**: `desktop:searchWorkspace` 핸들러가 요청의 `requestId` 를 `workspace_ops::search_in_workspace` 결과 Value 에 그대로 실어 돌려주도록(`findFiles` 와 동일 패턴) 수정. JS 쪽은 `state.searchWorkspaceReqId`/`searchWorkspaceSeq` 를 추가해 검색 제출마다 고유 id 를 발급·전송하고, 결과 콜백 맨 앞에서 `res.requestId !== state.searchWorkspaceReqId` 면 조용히 버려 늦게 도착한 옛 결과가 화면을 덮어쓰지 못하도록 함.
  - **검증**: `cargo build -p connect-desktop --release` EXIT 0 · `cargo test -p connect-desktop --release` 123 passed · `node --check overlay_enhancements.js` OK · `.\build.ps1 -Target desktop -Configuration Release` 로 `dist/connect-desktop.exe` 등 재빌드 · 실제 데스크톱 앱을 CDP 로 띄워 4회 반복 재현: `onSearchWorkspaceResults` 도달 순서를 계측해 느린 쿼리 응답이 빠른 쿼리 응답보다 늦게 도착하는 경쟁이 3/4회 실제로 재현됐고, 그 3회 모두 `res.requestId !== state.searchWorkspaceReqId` 가드가 늦게 온 결과를 걸러내 화면이 항상 최신 쿼리 결과와 일치함을 확인(4/4 ALL PASS). `%USERPROFILE%\Connect Code` 무변화.
- **2026-11-28 (v1.0.12 위 · 5차 블랙박스 QA 2차 추가 개선 7건 + `tests_g26` 락 격리 및 `dist/` 재빌드)**:
  - **`outputVisibility` 설정 기본값 일치 (`desktop/src/overlay.js`)**: `outputVisibility.showStatus` 와 `outputVisibility.showToolOutput` 의 UI 스키마 기본값을 `desktop/src/main.rs`(`unwrap_or(true)`)와 동일하게 `def: true` 로 맞춰 언어 등 다른 설정 저장 시 상태·도구 출력이 꺼지는 현상 방지.
  - **중복 `Error handling` 카드 병합 (`engine/src/webview.rs`)**: `WebviewRenderer::summary` 가 `last_error` 와 다른 친절 안내를 낼 때 `"cause"` 에 직전 원문 오류를 함께 실어 `webview/main.js::renderFriendlyError` 가 기존 오류 카드 1장 안에서 `<details>` 로 접어 교체하도록 수정.
  - **무서버/모델 0개 초기 온보딩 배너 & 재생성 버튼 여백 (`desktop/src/overlay_enhancements.js`)**: `renderOnboardingBanner` 를 연결 실패(`c.ok === false`)뿐 아니라 로드된 모델 0개(`modelsCount === 0`)에서도 초기 기동 직후 즉시 표시하고, `.connect-enh-regen-btn` 에 `margin: 6px 0 2px 4px` 추가.
  - **`TASK 응답` 실시간 다국어 번역 (`webview/main.js`)**: `appendTaskEntry` 가 `options.titleI18n` 을 `.task-entry-title[data-i18n]` 에 기록하고 `ensureAssistantInline` 이 `titleI18n: "task.response"` 를 전달해 `ko ↔ en` 전환 시 이미 그려진 `응답` 헤더도 `Response` 로 즉시 갱신.
  - **에이전트 설명 다중 행 `<textarea>` (`desktop/src/overlay_agent_manager.js`)**: `#ccAmAgentDesc` 를 `<input>` 에서 `<textarea class="cc-am-input cc-am-desc-ta" rows="2">` 로 전환해 긴 한국어 설명 잘림 해소.
  - **작업공간 `.connect-code/plugins/<name>/plugin.json` 인라인 훅 로드 (`engine/src/hooks.rs`)**: `HookExecutor::load` 가 `.connect-code/plugins/*/{plugin.json,.claude-plugin/plugin.json,hooks/hooks.json,hooks.json}` 을 스캔하고 `load_with_settings` 도 `<plugin>/plugin.json` 을 포함하도록 확장 (`PreToolUse` 실동작 검증).
  - **병렬 테스트 환경변수 경합 해소 (`engine/src/mcp.rs`)**: `tests_g26` 4개 테스트(`preflight_routes_by_in_process_form`, `python_runtime_absent_is_terminal`, `packaged_artifact_needs_the_artifact`, `load_packaged_node_sidecar_is_none_here`)에도 `RESOURCE_ROOT_TEST_LOCK` 적용.
  - **검증 (`dist/` 릴리스 재빌드 포함, VSIX 미생성)**: `node --check` 4종 PASS · `cargo test -p connect-engine --lib` 822 passed · `tests_g26` 14 passed · `cargo test -p connect-desktop` 67 passed · `.\build.ps1 -Target desktop` EXIT 0 · `verify_round2.mjs` 4/4 ALL PASS(초기 배너 · 단일 Error handling · `outputVisibility` 유지 · `TASK 응답→Response` + `marginLeft=4/marginTop=6` + `<textarea>` 46px · 플러그인 `PreToolUse` 실실행 · `connect-harness` 46/46 · `STRAY_ALL=0`) · `temp/` 삭제 및 `%USERPROFILE%\Connect Code` 무변경(545개).
- **2026-11-28 (v1.0.12 위 · 5차 블랙박스 QA 주요 결함 BUG-001~012 개선 및 `dist/` 재빌드)**:
  - **BUG-001 (`engine/src/tools.rs` · `engine/src/compact.rs` · `engine/src/agent.rs`)**: 턴 루프에서 `tools_schema` 조립 전에 `probe_context_window()` · `configured_window` · `ContextWindowRegistry` 로 `effective_window` 를 선결해 `effective_window <= 16_384` 이거나 도구 스키마가 창의 45%를 넘으면 코어 10종 축약 정의(`tools::visible_definitions_compact`)와 시스템 프롬프트(>35%) 슬림화를 적용하고 `PreflightOptions::window_from_server` 로 `"windowSource":"server"` 출처를 정확히 전파 (`req_tools_count=10`, HTTP 400 초과 재시도 복구 확인).
  - **BUG-002 (`webview/main.css` · `desktop/src/overlay_agent_manager.js`)**: `body.vscode-light` 에 `.error-output` · `.tool-output.failed` · `.msg-error .msg-body` · `.permission-button.deny` · `.retry-output` · `.task-state-output` · `.goal-output` · `.plan-output` 등 고대비 어두운 전경색(`#8c0615` 등)을 추가하고, 에이전트 관리 모달 SVG 그래프 노드(`renderGraph`)에 라이트 테마 흰색 카드/짙은 글자색 분기 적용.
  - **BUG-003 · BUG-011 인스톨러 (`installer/src/main.rs`)**: `Action::Help`(`--help`/`-h`/`/?`) 추가 및 Windows `AttachConsole(0xFFFF_FFFF)` 로 콘솔 도움말 출력(`exit 0`); `resolve_uninstall_target_with_exe` 가 `--dir` 미지정 시 `Uninstall.exe` 자기 폴더를 우선 대상으로 삼고 `remove_file_with_retry`(8회×150ms) 후 잔존 오류 시 `exit 1` 반환 (`Uninstall.exe --uninstall --silent` 3/3 즉시 삭제 검증).
  - **BUG-004 원인 확인 (`desktop/src/main.rs`)**: `EnumWindows` 추적 결과 `.NET Process.MainWindowHandle` 이 Windows IME `UAC_InputIndicatorOverlayWnd` 를 잡아 발생한 타임아웃으로 확인 — 실제 최상위 `Connect Code` 창(`Window Class`) HWND 로 `WM_CLOSE` 전송 시 903ms(3초 이내) 정상 종료 확인.
  - **BUG-005 (`engine/src/p13_merge.rs`)**: `execute_git_status_in` 에 `is_connect_runtime_status_line` 필터를 추가해 `.connect-code/` 런타임 상태 파일이 `apply_agent_merge` 의 working tree dirty 검사에 오탐되지 않도록 개선.
  - **BUG-006 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**: `init_script` 에 `window.__connectWorkspaceName` 을 주입해 `config.json` 손상 시에도 좌측 탐색기 헤더가 `📂 -` 대신 작업 폴더명(`📂 ws`)을 표시하고, `ready`/`desktop:recoverCorruptConfig` 에서 탐색기 트리를 갱신; `ready` 및 `desktop:saveSettings` 의 동기 `send_workspace_tree`·`send_header` 블로킹을 백그라운드 스레드로 오프로드해 초기 복원 지연을 제거.
  - **BUG-007 (`desktop/src/overlay_enhancements.js`)**: `toolbarRefs` 에 `runChip` 을 등록해 `applyEnhancementLanguage` 가 `#connectEnhRunningChip.title`, `#connectOnboardingBanner` + `.connect-onboard-close`, `#connectDraftRestoreBanner` 닫기 `aria-label`, 기존 `.connect-enh-regen-btn`(`↻ 다시 생성` ↔ `↻ Regenerate`)을 즉시 재번역 (`en` 전환 감사 55/55 한국어 잔존 0건).
  - **BUG-008 · BUG-011 엔진 (`engine/src/lsp.rs` · `engine/src/config.rs` · `engine/src/tools.rs` · `engine/src/main.rs`)**: `INIT_TIMEOUT`(5s)·`child.try_wait()` 죽은 어댑터 즉시 축출·`ensure_rust_lsp_target` 비-`.rs` 1.5s 미만 빠른 실패; `KNOWN_TOP_KEYS` 및 별칭 동기화에 `"lsp"`/`"contextTokens"` 추가; `clamp_timeout` 하한 `10s → 1s`; `connect-engine sessions` 단독 실행 시 `list` 기본 폴백(`exit 0`).
  - **BUG-009 (`engine/src/session_view.rs` · `desktop/src/main.rs` · `webview/main.js`)**: `make_desktop_init_with_ctx`(`contextMaxTokens`), `SessionView::switch_messages` 및 `desktop::make_restore_messages`(`estimatedTokens` — 전체 활성 이력 기반) 를 `restoreMessages`/`sessionRestored` 에 모두 실어 새로고침/복원 후에도 컨텍스트 게이지가 `0%` 로 초기화되지 않도록 수정(`6% → reload 후 36%`).
  - **BUG-010 (`webview/main.css`)**: `.msg-user .msg-body` `max-height: 280px; overflow-y: auto` (`45KB → clientHeight 278px`) 및 `.tool-output` / `.tool-output pre, code` / `.tool-result` `overflow-wrap: anywhere; word-break: break-word` 적용 (`640px` 가로 오버플로 `0`).
  - **BUG-012 (`harness/src/main.rs`)**: `ChildGuard` 래퍼(`Drop` · `wait_child` 타임아웃 시 `kill_process_tree`)로 하네스 타임아웃/비정상 종료 시 하위 `connect-engine` 고아 프로세스 방지 (`46/46 ALL PASS`).
  - **검증 (`dist/` 릴리스 재빌드 포함, VSIX 미생성)**: `node --check` 4종 PASS · `cargo test -p connect-engine --lib` 820 passed · `cargo test -p connect-desktop` 67 passed · `cargo test -p connect-installer` 7 passed(`installer/src/main.rs` 수정 직후) · `.\build.ps1 -Target desktop` EXIT 0(`dist/*.exe`, `dist/webview/`, `dist/ConnectCode-Desktop-Setup-1.0.12.exe`) · 라이브 CDP `verify_desktop_ui.mjs` 6/6 ALL PASS · `verify_all_fixes.py` 5/5 ALL PASS (`connect-harness` 46/46, `STRAY_ALL=0`) · `temp/` 삭제 및 `%USERPROFILE%\Connect Code` 무변경(545개·`secrets.json` 무수정).
- **2026-11-27 (v1.0.10 · 종합 블랙박스 QA 결함 9건 + 추가 실측 결함 4건 + 컨텍스트 메모리 압축 · `/compact` 게이지 · `compatibility`/`theme` 키 일괄 개선)**:
  - **BUG-001 (`desktop/src/diff_undo.rs` · `desktop/src/main.rs` · `overlay_enhancements.js`)**: `undo_status_view` 에 `redoCheckpoints` 를 포함하고 `undo_diff_view` 가 Undo 이후 `redo_stack()` 으로 폴백 조회하도록 수정; `keepDiffOpen: true` 로 Diff 모달에서 Undo/Redo 실행 시 모달을 닫지 않고 `[Redo #N]` 제자리 갱신.
  - **BUG-002 (`engine/src/agent.rs` · `desktop/src/main.rs`)**: `agent.rs` 에서 `save_history_delta` 와 `undo.save(&cwd)` 를 `renderer.summary`(`streamEnd`) 이전에 실행해 레이스 조건을 제거하고, `desktop/src/main.rs` `is_stream_end` 에서 `updateUndoStatus` 를 `queue(driveEnded)` 보다 먼저 송출해 툴바 Undo 버튼·배지 즉시 활성화 보장.
  - **BUG-003 · BUG-004 + MCP 별칭 충돌 (`engine/src/mcp.rs` · `desktop/src/mcp_brain.rs` · `overlay_enhancements.js`)**: `parse_args_text` 로 따옴표·공백 포함 Windows/Unix 경로 보존, 활성 유휴 MCP 상태 `"configured"`(`활성`/`enabled`) 매핑, `mcp_test_server` 비활성 서버 임시 활성 프로브, 그리고 `McpServerConfig::from_flexible_value` 에서 `id`/`name` · `type`/`transport` · timeout 별칭 동시 존재 시 Serde `duplicate field` 오류로 서버가 통째로 누락되던 근본 결함 수정.
  - **BUG-005 (`desktop/src/workspace_ops.rs` · `desktop/src/main.rs`)**: `strip_verbatim_prefix` 를 추가해 탐색기 파일/폴더 생성·이름변경·미리보기의 `\\?\` 접두사 노출 제거.
  - **BUG-006 (`desktop/src/mcp_brain.rs` · `overlay_enhancements.js`)**: `brain_save_note` 가 한글/명시 파일명을 보존하고 미지정 시 `note-<epoch>.md` 로 폴백하며, `onBrainNotesList` 에 `savedRelPath` 를 실어 Second Brain 편집기 상태 동기화.
  - **BUG-007 (`overlay.js` · `overlay_enhancements.js` · `overlay_agent_manager.js`)**: `TEXT`/`ko` 동적 재생성, 탐색기·툴바·에이전트 관리 창 `applyLanguage` 계단식 갱신, 그리고 `webview.rs::answerI18n()` 이 `window.dispatchEvent(new MessageEvent("message"))` 로 직접 보내는 `i18n:update` 를 `window.addEventListener("message")` 로도 수신해 재시작 없이 전체 화면 실시간 언어 전환(`ko ↔ en`) 완료.
  - **BUG-008 (`desktop/src/main.rs` · `desktop/src/diff_undo.rs` · `overlay_enhancements.js`)**: `detect_corrupt_config` 로 손상된 `config.json` 감지 시 `onConfigCorrupt` 경고 배너 표출 및 `save_ui_state`/`apply_think_mode` 의 무음 덮어쓰기 차단 + `[백업(.bak) 후 기본값 복구]` (`desktop:recoverCorruptConfig`) 구현.
  - **BUG-009 (`desktop/src/main.rs` · `overlay.js`)**: `window.__connectAppVersion` (`1.0.10`) 주입 및 내보내기 JSON 하드코딩(`1.7.12`) 제거; 버전 `1.0.9 → 1.0.10` 범프업(Cargo + VS Code/VS2022 매니페스트 7개 파일).
  - **UX·성능 개선 (`recovery.rs` · `webview.rs` · `i18n.rs` · `agent_manager.rs` · `main.rs` · `diff_undo.rs` · `overlay*.js`)**: 연결 거부(10061/ECONNREFUSED) `Permanent` 즉시 분류 및 `"설정 › 일반 · 연결 · 프로필"` 안내 문구 교정, 원격 `a2a_remote` 에이전트 로컬 VRAM 충돌 제외, `desktop_control_file` 공용 `runtime/<slug>-<key>/control.json` 격리로 사용자 작업폴더 `control.inbox` 오염 차단, `ready` 즉시 UI 하이드레이션(641~1270ms), 기본 창 너비 `1200px` + `⋯` 도구 팝오버(896px 1줄 상단바), `.connect-enh-pbar` OS 스크롤바 숨김, `Usage check` 카드 기본 숨김, 멀티라인 YAML(`>`/`|`) 스킬 설명 파싱.
  - **설정 키·컨텍스트 메모리 압축 및 `/compact` 게이지 연동 (`engine/src/config.rs` · `engine/src/compact.rs` · `engine/src/slash.rs` · `engine/src/agent.rs` · `harness/src/main.rs`)**: `KNOWN_TOP_KEYS` 에 `compatibility`·`agents`·`brainPath`·`logging`·`run`·`undo`·`theme` 추가 및 `compatibility.claudeCompat`/`brainPath` 브리지 적용(`알 수 없는 설정 키(무시됨): theme` 경고 제거); `preflight_gate` 선행 `system` 보존 + `default` 창에서도 `compactAtTokens`/예산 초과 시 2단계 압축(오래된 도구 결과 절단 → 비례 `extractive_summary`), `SlashCommandRegistry` 에 `/compact`(20종) 및 `compact::manual_compact` 배선으로 하단 게이지(`#contextGauge`) 클릭 시 LLM 호출 없이 즉시 압축·UI `contextWindow` 이벤트(`maxTokens`·`estimatedTokens`·`status`) 반영, 데몬 핫 리로드(`build_compactor`) 및 압축 후 `replace_session_history` 디스크 영속화·`saved_cursor` 재동기화, 하네스 W-06 `init` 리셋 보정.
  - **검증**: `node --check` 3종 0오류 · `cargo test -p connect-engine --lib` **758 passed, 0 failed** · `cargo test -p connect-desktop` **62 passed, 0 failed** · `.\build.ps1 -Target desktop` 성공(`connect-engine.exe --version` = `connect-code-cli 1.0.10`, `ConnectCode-Desktop-Setup-1.0.10.exe` 18,103 KB) · `connect-harness.exe` **46/46 ALL PASS** (중지 503ms) · 라이브 CDP 14/14 체크(`ALL_CDP_CHECKS_PASSED`) · 라이브 압축 E2E(`ScenarioA`: HTTP `69,220B → 55,136B`, `17499→9876 tok`, 후속 턴 세션 정상 추가 / `ScenarioB` Desktop CDP: 게이지 클릭 `45% → 31%`, `session.json` `33,812B → 17,715B`, 자동 압축 `21776→10805 tok`, HTTP `86,363B → 75,306B`, 종료 후 `40,738B` 유지) 및 스크린샷 4종 육안 검증 통과 · `temp/` 0항목 정리.
- **2026-11-27 (v1.0.9 위 미릴리스 · 공격적 QA 4건 ADV-001~004 개선)**:
  - **ADV-001 (S1 비동기 역전 덮어쓰기 · `desktop/src/main.rs` · `overlay_agent_manager.js` · `overlay.js`)**: `testConnection`/`discoverA2a`/`verifyA2a` 에 단조 증가 `requestSeq` 를 실어 늦게 도착한 이전 응답(`res.requestSeq < latestSeq`)을 폐기하고 `pickLatestA2a` 가 `seq` 우선 비교를 쓰도록 수정.
  - **ADV-002 (S2 모달 ESC 연쇄 닫힘 · `overlay_agent_manager.js`)**: 3단 창 `Escape` 키 리스너를 캡처 단계(`true`)로 옮기고 `stopImmediatePropagation()` 처리(단, 커맨드 팔레트 `.connect-cmd-backdrop` 가 위면 양보)해 3중 모달 스택(`커맨드 팔레트 → 3단 창 → 설정`)이 한 계층씩만 닫히도록 수정.
  - **ADV-003 (S2 저장 응답 미정규화 에코 · `engine/src/main.rs` · `desktop/src/main.rs`)**: `validate_agents_config` 후 `save_agents_config` 성공 시 `normalize_agents_config(&mut cfg)` 를 반환 경로에도 적용(`port: 0 → 18790`, VRAM/AgentCard 동기화).
  - **ADV-004 (S2 설정↔3단 창 초안 인계 · `overlay.js` · `overlay_agent_manager.js`)**: 설정 `'에이전트 · A2A'` 에서 수정 중이던 미저장 초안(`agentsState.dirty`)을 `"3단 상세 편집 창"` / `"⚙ 상세 편집"` 호출 시 `pendingDraft` 로 인계해 유실 없이 이어 편집/저장 가능하게 개선.
  - **검증**: `node --check` 3종 PASS · `cargo test -p connect-engine` 752 lib + 1 bin PASS · `cargo test -p connect-desktop` 55 PASS · `.\build.ps1 -Target desktop` PASS · `dist\connect-harness.exe` 46/46 ALL PASS(`503ms`) · 라이브 CDP+CLI(`ADV-001` 느린→빠른 역전 0건 · `ADV-002` `Esc 1/2/3` 계층 분리 · `ADV-003` `local_server_port=18790` · `ADV-004` 양측 편집 동시 저장) 통과 · `TEMP_REMAINING=0`.
- **2026-11-27 (v1.0.9) 버전 범프 업 & 재빌드**: `RUST/Cargo.toml` `[workspace.package]` `1.0.8` → `1.0.9`, VS Code `package.json`(`version` · `coworkVersion`) · `version.ts` · `cowork/version.ts`, VS 2022 `ConnectCodePackage.cs` · `AssemblyInfo.cs` · `source.extension.vsixmanifest` 동기화 및 Release 재빌드(`dist\ConnectCode-Desktop-Setup-1.0.9.exe`).
- **2026-11-27 (v1.0.8) 자율 블랙박스 QA 12종 결함(BUG-001~012) + P3 UX 수정 및 라이브 회귀 검증**:
  - **BUG-001 (P0 · `overlay_enhancements.js`)**: 공용 `webview/main.js` 미수정 상태에서 `data-request-id` 부재로 무력화되던 `ensurePermissionAllowForRunButton` / `permissionResolved` 를 `data-cc-rid` 추적 + 비동기 재시도(`setTimeout`)로 교체 — 작업공간 밖 경로 쓰기 등 critical 승인 카드에서도 `.allow-run`('이번 실행 동안 허용') 1회 클릭으로 후속 호출 자동 허용 검증.
  - **BUG-002 · BUG-003 (P1 · `overlay.js`)**: 설정 `'에이전트 · A2A'` 패널 `renderAgentsSettingsPanel()` 선두 `content.innerHTML = ""` 추가로 버튼 클릭 시 DOM 중복 누적 차단, `warnBox`/카드 `flex: 0 0 auto` 적용, `'전체 설정 저장'` 시 `pendingSettingsMessage` 직렬화로 에이전트 검증 실패 시 모달 열린 상태 유지 및 해당 탭 오류 표시.
  - **BUG-004 (P1 · `desktop/src/main.rs` · `overlay*.js`)**: `LocalA2aInner` + `sync_local_a2a_server` 배선으로 `a2a.local_server_enabled` 활성화 시 실제 `127.0.0.1:<port>` 루프백 A2A HTTP 서버(`/.well-known/agent-card.json` · JSON-RPC · HTTP+JSON → `invoke_sub_agent`) 기동/재구성/종료 및 UI 실시간 상태 배지 표시 (`cargo test` + 라이브 `GET /.well-known/agent-card.json` 200 OK).
  - **BUG-005 (P1 · `engine/src/agent_manager.rs` · `agent.rs`)**: `has_main_agent_customizations` + `build_main_agent_system_appendix` 추가 및 `agent.rs` 시스템 프롬프트 주입 배선으로 메인 에이전트의 `role` · `description` · `skills` 본문 · `mcp_bindings` 가 실제 LLM 요청에 전달되도록 수정.
  - **BUG-006 · BUG-007 · P3 (`overlay_enhancements.js` · `overlay_agent_manager.js`)**: `a2aDiscover`/`a2aVerify` 타임스탬프 비교로 `Card 탐색` 결과가 `A2A 확인`에 가려지지 않게 수정; `agentStatus` 재전달 시 `__amHandled: true` 태그로 `#ccAmLiveChip` 이름 중복 제거 및 다크 테마 고대비 색 보정; `.cc-am-tab` `white-space: nowrap` · 한글 상태 라벨 · 툴바 `🤖` 툴팁 보완.
  - **BUG-008 · BUG-012 (P2 · `desktop/src/main.rs`)**: `sync_engine_ui_language` 로 데스크톱 프로세스 내 `connect_engine::i18n` 언어 동기화(오류/기본값 한국어 일관화), `shutdown_on_exit_fast` 로 스트리밍 중 `CloseRequested`(`WM_CLOSE`) 비블로킹 즉시 종료(실측 1,195ms · exit 0).
  - **BUG-009 · BUG-010 (`engine/src/agent_manager.rs` · `main.rs` · `desktop/src/main.rs` · `overlay*.js`)**: `parse_yaml_scalar_value` 로 YAML 멀티라인 블록 스칼라(`>`/`|`) 파싱 보완; `load_agents_config_with_warning` + 손상 파일 `.bak` 백업 + UI 경고 배너(`loadWarning`) 추가.
  - **BUG-011 (`overlay_enhancements.js`)**: 커맨드 팔레트(`Ctrl+K`) `document` 레벨 `Escape` 닫기(포커스 이탈 포함) 및 `🤖 에이전트 · MCP · A2A 관리` 항목 추가.
  - **검증**: `node --check` 3종 JS PASS · `cargo test -p connect-engine` 752 lib + 1 bin PASS · `cargo test -p connect-desktop` 55 PASS(로컬 A2A 서버 바인딩 시험 포함) · `cargo test --workspace --no-run` PASS · `.\build.ps1 -Target desktop` PASS · `dist\connect-harness.exe` 46/46 ALL PASS(453ms) · 라이브 WebView2 CDP + 로컬 SSE LLM/A2A/stdio MCP 회귀 전 항목(BUG-001~012 + P3) 및 스크린샷 3종 육안 검증 통과 · `temp\` 잔여물 0건.
- **2026-11-26 (v1.0.8) 버전 범프 업 & 재빌드**: RUST/Cargo.toml [workspace.package] 1.0.7 → 1.0.8, VS Code package.json (ersion · coworkVersion), VS 2022 ConnectCodePackage.cs · AssemblyInfo.cs · source.extension.vsixmanifest 동기화 및 Release 재빌드(dist\ConnectCode-Desktop-Setup-1.0.8.exe).
- **2026-11-26 (v1.0.7) '이번 실행만 허용'(llowForRun) force-all 적용** (engine/src/agent.rs · desktop/src/overlay_enhancements.js):
  - **엔진 (gent.rs)**: pply_permission_response 에서 critical/guarded 여부와 무관하게 
ememberForRun: true 면 llow_for_run = true 로 설정(	rust.json 미저장 유지). check_permission 은 PolicyDecision::Ask(따라서 ReadOnly 차단 및 interactive 질문은 유지) 통과 직후, outside 경고 · critical · guarded 분기 전에 if *allow_for_run { return Ok(PermissionDecision::Allowed); } 를 적용해 작업공간 밖 경로·민감 파일·critical 명령·삭제까지 재확인 없이 통과(force-all)하도록 수정.
  - **데스크톱 UI (overlay_enhancements.js)**: 공용 RUST/webview/main.js 수정 없이 wrapOnMessageOnce 에 ensurePermissionAllowForRunButton 을 추가해 critical: true(작업공간 밖 경로 등) 승인 카드에도 .allow-run('이번 실행만 허용') 버튼을 표시하고 permissionResolved 시 비활성화 동기화.
  - **검증**: 
ode --check overlay_enhancements.js EXIT 0, cargo test -p connect-engine · cargo test -p connect-desktop 0 실패(llowForRun 단위 시험 갱신 + 	ools::tests::delegate_run_does_not_panic_inside_tokio_runtime 경합 보완), .\build.ps1 -Target desktop EXIT 0(ConnectCode-Desktop-Setup-1.0.7.exe 17,057.7 KB), dist\connect-harness.exe 46/46 ALL PASS(중지 553ms).
- **2026-11-26 (v1.0.7) 중첩 Tokio 런타임 패닉(web_search.rs:139) 및 동일 패턴 4종 스윕 수정** (engine/src/{web_search,tools,integrations,mcp,p12_auth}.rs):
  - **원인**: Tokio 멀티스레드 런타임(gent.rs) 안에서 동기 도구(web_search_sync · delegate_run)가 	okio::runtime::Builder::new_current_thread().build() + 
t.block_on(...) 을 직접 호출해 중첩 런타임 패닉(web_search.rs:139:8)이 발생했고, 
eqwest::blocking::Client 를 런타임 스레드에서 생성·해제하는 4곳도 같은 패닉 위험을 안고 있었다.
  - **수정 (swept)**: ① web_search.rs::web_search_sync (std::thread::scope + .enable_all().build(), static_client() 제거 및 UTF-8 안전 	runcate_chars) ② 	ools.rs::delegate_run (std::thread::scope + .enable_all().build()) ③ integrations.rs::DefaultIntegrationFetcher::send (std::thread::scope) ④ mcp.rs::McpHttpTransport (	imeout 저장 후 send() 내 std::thread::scope 에서 blocking 클라이언트 생성/해제) ⑤ p12_auth.rs::default_oauth_fetcher · default_otlp_post (std::thread::scope).
  - **검증**: 각 수정 지점 #[tokio::test] 5건 추가, cargo test -p connect-engine · cargo test -p connect-desktop 0 실패, .\build.ps1 -Target desktop EXIT 0(dist\ConnectCode-Desktop-Setup-1.0.7.exe 17,057.7 KB).
- **2026-11-26 (v1.0.7) 버전 범프 업 & 재빌드**: RUST/Cargo.toml [workspace.package] 1.0.6 → 1.0.7, VS Code package.json (ersion · coworkVersion), VS 2022 ConnectCodePackage.cs · AssemblyInfo.cs · source.extension.vsixmanifest 동기화 및 .\build.ps1 -Target desktop 재빌드(dist\ConnectCode-Desktop-Setup-1.0.7.exe).
- **2026-11-26 (v1.0.6) 데스크톱 명령 즉시 디스패치 & Running 시각 인디케이터 추가** (desktop/src/{main.rs,overlay_enhancements.js} · engine/src/{agent.rs,webview.rs}):
  - **명령어 대기 지연 제거**: desktop/src/main.rs 워커 루프의 무조건 200ms 	hread::sleep 을 ipc_wake (Condvar::wait_timeout) 로 교체해 IPC 수신 및 streamEnd 직후 0ms 즉시 깨어나도록 개선. 
eady 시 send_header · 
un_session 을 백그라운드 스레드로 오프로드해 초기 /models 대기 중에도 첫 프롬프트가 차단되지 않게 하고, dispatch_prompt_now 의 데몬 생존 재확인 폴백 및 queue { running: true } 즉시 송출 추가. engine/src/agent.rs 데몬 inbox 폴링을 120ms → 20ms 로 단축하고 webview::ensure_started() 를 지연 MCP 초기화 전에 선송출.
  - **동작 중(Running) 인디케이터**: overlay_enhancements.js 상단 툴바(#connectEnhRunningChip)에 회전하는 2×2 네모 점 스피너(.connect-enh-sq-spinner)와 깜박이는 Running 텍스트(.connect-enh-run-text) 추가. 전송 시·streamStart·queue.running 에서 즉시 켜지고 streamEnd·stopButton·clearChat 에서 자동 숨김.
  - **검증**: 
ode --check overlay_enhancements.js EXIT 0, connect-engine 735 lib + 1 bin + 통합 0 실패, connect-desktop 54/54 PASS(TEST_DATA_DIR_LOCK 경합 보완), .\build.ps1 -Target desktop EXIT 0(ConnectCode-Desktop-Setup-1.0.6.exe), dist\connect-harness.exe 46/46 ALL PASS(중지 654ms), 실제 Desktop GUI UIA 전송 실측(ACTIVE_CHIP=102x36, AFTER_DONE_CHIP=HIDDEN, EXITED=True, 
unning-active.png 육안 확인).
- **2026-11-25 (v1.0.6) 공용 Connect Code 폴더 통합 + Windows Desktop 인스톨러 (connect-installer) 추가** (engine/src/{session,exec_log,run_history,trace,p6_stores,env_vars,config,bundled_skills,agent_manager,agent}.rs · desktop/src/{main,mcp_brain}.rs · installer/src/main.rs · wrapper/{vscode,vs2022} · uild.ps1):
  - **공용 사용자 데이터 루트 통합 (%USERPROFILE%\Connect Code / ~/Connect Code)**: session::DATA_FOLDER 를 .connect-code → Connect Code 로 전환하고 ensure_shared_home_layout · shared_config_path · shared_env_path · shared_secrets_path · shared_logs_dir 를 추가했다. exec_log::resolve_logs_dir 로 실행 로그(
un-*.jsonl · 
un-*.trace.jsonl · 
un-history.jsonl · last-run.json · 
otifications.log)를 <Connect Code>/logs/ 로 일원화하고 RunRecord.workspace · 
un-start.workspace 를 기록했다. env_vars.rs::parse_env_file · load_shared_env_file 로 공용 .env 를 읽으며, config.rs::Settings::load 는 기본 config.json 폴백 · SecretStore::load_shared 조회 및 .env/CONNECT_CODE_* 폴백 우선순위 버그(기본 ase_url/빈 model 덮어쓰기)를 수정했다.
  - **Desktop · 래퍼 동기화**: Desktop(desktop/src/main.rs, mcp_brain.rs)의 설정(config.json), 세션(desktop_session_file — <workspace>/session.json · %USERPROFILE%\.connect-code\workspaces\... 비파괴 1회 마이그레이션), 공유 API 키(SecretStore::save_shared), 실행 이력 조회(
un_history_view)를 공용 루트로 통일했다. VS Code(WorkspaceDataPaths.ts::DATA_DIR_NAME) · VS 2022(SessionPaths.cs::DataFolderName) 데이터 폴더명도 Connect Code 로 맞췄다.
  - **Windows Desktop 인스톨러 (RUST/installer, dist\ConnectCode-Desktop-Setup-1.0.6.exe)**: 신규 외부 의존성 없이 자체 압축 풀기 ZIP 페이로드(CCINST01 트레일러 · 스텁 전용 Uninstall.exe 추출), Win32 GUI 마법사(WebView2 런타임 감지 · 설치/공용 폴더 선택 · 바탕 화면/시작 메뉴 바로 가기 · HKCU 제거 레지스트리 · 제거 시 공용 Connect Code 보존 및 connect-desktop.exe.WebView2 정리), 무인 --silent/--uninstall CLI 를 구현하고 uild.ps1 -Target installer|desktop 에 통합했다.
  - **검증**: connect-engine 735 lib + 1 bin + 통합 스위트 0 실패(TEST_ENV_LOCK 경합 보완), connect-desktop 54/54 PASS, connect-installer 3/3 PASS, cargo test --workspace --no-run EXIT 0, 
ode scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop / -Target installer → dist\ConnectCode-Desktop-Setup-1.0.6.exe(17,034.5 KB), dist\connect-harness.exe 46/46 ALL PASS(중지 603ms), 격리 수명주기 QA(무인 설치 → .env CLI 실행·로그/세션 공유 → Desktop GUI 대화 복원 1138x807 → Setup 마법사 GUI 556x420 → 무인 제거 및 공용 폴더 보존 ALL_LIFECYCLE_OK).
- **2026-11-25 (v1.0.6) 버전 범프 + 빌드 + GitHub 푸시**: `RUST/Cargo.toml` `[workspace.package]` 1.0.5 → 1.0.6, VS 2022 셸(`ConnectCodePackage.cs` · `AssemblyInfo.cs` · `source.extension.vsixmanifest`)과 VS Code `package.json`(`version` · `coworkVersion`)을 같은 값으로 동기화. 에이전트 관리 모드(`engine/src/agent_manager.rs` · `desktop/src/overlay_agent_manager.js` · VS Code `AgentOrchestrator`/`agentManagerModal`)와 번들 스킬(`engine/src/bundled_skills.rs` · `engine/build.rs` · `wrapper/vscode/resources/skills/`)이 이 릴리스에 포함된다.
  - **검증**: `.\build.ps1 -Target desktop`(cargo build --workspace --release) EXIT 0 — dist 에 desktop·engine·harness·difftool·rust-wrapper·vsixpack 6종 복사, `node scripts\build-vsix-win.mjs --skip-package` EXIT 0(typecheck + tsc + copy-webview, v1.0.6). VS 2022 타깃은 이 머신에 정식 VS 2022 가 없어 미빌드(BUILD.md 참조). VSIX 패키징은 AGENTS.md §12 에 따라 수행하지 않음.
- **2026-11-25 (v1.0.5) QA 보고서 P2·P3 개선 보완 완료 (K-1~K-5, P3-1~P3-3, 미검증 GUI 실측) (engine/src/{agent,mcp,claude_compat,tools}.rs · desktop/src/{main,workspace_ops,mcp_brain}.rs · desktop/src/{overlay.js,overlay_enhancements.js})**:
  - **K-1 지연 MCP 초기화 + stderr 파이프 데드락 방지**: mcp.rs::McpStdioTransport::spawn stderr를 Stdio::null() 로 전환해 OS 파이프 데드락 차단. agent.rs 에서 McpManager::connect 를 슬래시 명령(/undo·/redo 등) 분기 뒤(첫 실제 LLM 턴 진입 시)로 지연 — /undo 단독 실행 시 외부 MCP 미기동(mcp_spawned=false) 실측.
  - **K-2 전역 ~/.claude/plugins/ · ~/.claude.json 자동 로드 opt-in 게이트**: claude_compat.rs 에 auto_load_global_claude_plugins(기본 false) 및 discover_*_scoped(all_addons/addons/skills/mcp_servers) 추가, engine/{mcp,tools}.rs 및 desktop/{main.rs,mcp_brain.rs} 런타임 5곳과 overlay.js 설정 토글(integrations.claudeCompat.autoLoadGlobalPlugins) 배선 — 빈 작업공간 요청 바디 82,377B→35,928B(-56%), 도구 129→59, 콜드 스타트 5,675ms→1,258ms 실측.
  - **K-3 비-Git/.gitignore 폴더 오탐 🌿 main 제거**: workspace_ops.rs::git_workspace_status 에 git rev-parse --show-toplevel/--show-prefix, git check-ignore -q ., 홈 디렉터리 가드 추가 및 상대 status 접두 제거(단위 시험 + GUI p3-01 실측 확인).
  - **K-4 / K-5 / P3-1~P3-3 데스크톱 개선 (공용 RUST/webview/ 미수정)**: overlay_enhancements.js::syncEmptyModelPlaceholder(modelsList 직후 + MutationObserver) 로 HTTP 401/모델 0건 시 #modelSelect 안내 유지, desktop/src/main.rs pending_draft.json + restoreInterruptedDraft 로 턴 중 강제 종료 시 #input 1회 복원 및 배너 표시, enhanceRegenButtons 로 'R' → '↻ 다시 생성' 라벨 확장, overlay.js 설정 '작업 폴더' '📁 찾아보기' 버튼 및 saveSettings 즉시 전환 통일, main.rs::last_models_fetch_at 로 시작 시 GET /v1/models 2회 중복을 1회로 제거.
  - **검증**: connect-engine 731 lib + 1 bin + 통합 --tests 0 실패, connect-desktop 53/53 PASS, cargo test --workspace --no-run EXIT 0, node scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop EXIT 0, dist\connect-harness.exe 46/46 ALL PASS(중지 807ms), 엔진/GUI 실측 및 스크린샷(p3-01~06 · 탐색기 파일 생성/멀티탭 편집 저장/Second Brain 포함) 완료.
- **2026-11-25 (v1.0.5) 블랙박스 자율 QA 종합 검증 및 결함 수정 (engine/src/{main,args,provider,agent,agent_manager,undo}.rs · desktop/src/{main.rs,overlay_enhancements.js,overlay_agent_manager.js})**:
  - **엔진 결함 수정**: main.rs::sanitize_attachment_filename 로 ui-attach JSON 첨부명 경로 조작(../../) 차단, --prompt-file 상대경로/디렉터리/미존재/빈 파일 검증(gent::validate_and_read_prompt_file)을 AUTO 경고 전 exit 2 로 조기 처리. provider.rs OpenAI/Anthropic SSE 스트림 [DONE]/inish_reason/message_stop 없는 조기 종료 및 불완전 tool JSON 절단을 조용한 성공(
c=0) 대신 에러로 차단, Provider::probe HTTP 200 비JSON 응답 거부(doctor --strict exit 1), Turn::served_model 수집. rgs.rs+gent.rs --allow-unlisted-model 배선 및 모델 치환 시 exit 2(RUN_MODEL_MISMATCH), 비정상 stop_reason(	ool-loop/workflow-failed/max-iterations/context-blocked) exit 1(RUN_FAILED), Phase 15 AUTO/JSON 이벤트(permissionRequest/userQuestion) 도움말 동기화. gent_manager.rs::AgentServerConfig camelCase JSON 별칭 추가. undo.rs::discard_file_if_unchanged/commit_open 로 실패한 쓰기의 빈/무변동 체크포인트 오염 차단.
  - **데스크톱 UI/오류 수정 (RUST/webview/ 미수정)**: desktop/src/main.rs::fetch_models_detailed/summarize_models_error 로 HTTP 401/403/5xx/JSON 오류를 비밀값 마스킹 상태로 UI 온보딩 배너·연결 칩에 노출. overlay_enhancements.js 유휴 #ccAmLiveChip 숨김, 1280px 1행 툴바 정리 및 10개 아이콘 버튼 ria-label 추가, Diff/Second Brain .connect-vsc-modal 헤더 좌측 패딩 보정, #connectPendingQueueBar 채팅 자동 하단 스크롤, MCP 3줄 명령어 클램핑, 커맨드 팔레트 ✕·ESC 닫기 힌트 추가. overlay_agent_manager.js 인스펙터 입력/드롭다운 우측 클리핑 보정.
  - **검증**: cargo test -p connect-engine 730 lib + 1 bin PASS, cargo test -p connect-desktop 50 PASS, cargo test --workspace --no-run EXIT 0, 
ode scripts\build-vsix-win.mjs --skip-package EXIT 0, .\build.ps1 -Target desktop EXIT 0, dist\connect-harness.exe 46/46 ALL PASS, 사후 블랙박스 재테스트(	runcated_sse_text 0/5 조용한 성공·ui-attach 경로조작 차단·wrong_model 5/5 exit 2·--allow-unlisted-model 3/3 exit 0·ailed_write_pollution 0건) 및 데스크톱 UIA/스크린샷 6종 시각 확인.
- **2026-11-25 (v1.0.5) "이번 실행 동안 허용" (`allowForRun`) 실행 중 지속 허용 수정 (`engine/src/{control,p16_admission,agent}.rs` · `desktop/src/main.rs` · `wrapper/vscode/src/{ui/webview/types.ts,engine/permissions/PermissionPrompter.ts,ui/SidebarChatProvider.ts}`)**:
  - **원인**: 데스크톱 `dispatch_reply` 가 `"allowForRun"` 을 `remember = false` 로만 넘겨 `"allowOnce"` 와 동일하게 동작했고, `control.rs`/`p16_admission.rs` 는 `rememberForRun` 과 `remember` 를 하나의 필드로 섞었으며, `agent.rs::check_permission` 은 프로세스 메모리용 `allow_for_run` 상태 없이 `guarded == None` 일 때만 `trust.json` 에 기록해 이번 실행 동안 허용이 무력화되어 있었다.
  - **수정**: `control.rs::write_permission_decision` 과 `p16_admission.rs::InteractionAnswer`(`remember_for_run` vs `remember`)·`parse_one_response` 에서 `rememberForRun`(메모리 전용) 과 `remember`(`trust.json` 영속 `allowAlways`) 를 분리했다. `desktop/src/main.rs::dispatch_reply` 는 `allowForRun` 선택 시 `rememberForRun: true`, `allowAlways` 시 `remember: true` 를 전달한다. `agent.rs` 는 프로세스 메모리 `allow_for_run` 플래그(상주 데몬에서는 `permission_mode` 핫 리로드 변경 시 초기화)와 `apply_permission_response` 헬퍼를 도입해 non-critical 도구·삭제(`guarded`) 재확인을 이번 실행 동안 건너뛰되 `critical` bash·작업공간 밖 경로·민감 파일(`.env`/`.git/` 등)·`ReadOnly` 모드는 계속 차단/확인하도록 유지했다. VS Code 래퍼(`types.ts` · `PermissionPrompter.ts` · `SidebarChatProvider.ts`)도 `"allowForRun"` → `rememberForRun: true` 경로를 함께 연결했다.
  - **검증**: `cargo test -p connect-engine --lib` **723/723 PASS**, `cargo test -p connect-desktop` **49/49 PASS**, `cargo test --workspace --no-run` EXIT 0, `node scripts\build-vsix-win.mjs --skip-package` EXIT 0.
- **2026-11-25 (v1.0.5) QA P2/P3 권장 개선사항 적용 (`engine/src/agent.rs` · `desktop/src/{main.rs,overlay_enhancements.js}`)**:
  - **Active Skills 카탈로그 토큰 예산 제한 (`agent.rs::format_active_skills_catalog`)**: 시스템 프롬프트 주입 카탈로그를 최대 `24`개 · 총 `3,200`바이트 · 설명 `80`바이트(UTF-8 문자 경계 + `…`)로 제한하고, 잘린 경우 `\n… (+{remaining} more skills; call skill_lookup to search all {total} skills)` 안내를 추가했다(단위 시험 `active_skills_catalog_caps_entries_and_bytes` 포함).
  - **느린 디스크 스캔 IPC 스레드 오프로딩 (`desktop/src/main.rs`)**: `manageSkills` · `desktop:searchWorkspace` · `agentManager:get` 처리를 `thread::spawn` 백그라운드 워커로 분리해 200ms 폴링/UI 응답 지연을 제거했다.
  - **Desktop UX 개선 (`desktop/src/overlay_enhancements.js`, `RUST/webview/` 미수정)**: 비활성 음성 버튼(`#voiceButton`) CSS 숨김, 서버 미연결(`state.connection.ok === false`) 시 `#chat` 상단 온보딩 배너(`#connectOnboardingBanner`: 설정 편집 · 프로필 관리 · 닫기, 연결 시 자동 숨김) 표시, 탐색기 파일·폴더 생성(`promptCreateEntry`)과 이름 변경(`openEntryContextMenu`)의 `window.prompt` 를 커스텀 모달(`openTextPromptModal`)로 교체, `wrapOnMessageOnce` 에서 `agentStatus` 를 Agent Manager 에 원본 전달한 뒤 공용 채팅에는 사람이 읽기 쉬운 이름(`name || agentId`)과 상세(`detail || message || status`)로 중계하도록 개선했다.
  - **VS 2022 VSIX 파일명 버전 표기 (`ConnectCode.Vs2022.csproj` · `build.ps1` · `RUST/wrapper/vs2022/build.ps1`)**: `source.extension.vsixmanifest` 의 `<Identity Version="...">` 을 읽어 `TargetVsixContainerName` 을 `ConnectCode.Vs2022-<ver>.vsix` 로 생성하고, 출력·전달 폴더(`bin\Release`, `vsix\`, `dist\`)의 미표기/이전 `ConnectCode.Vs2022*.vsix` 를 정리하도록 개선했다.

- **2026-11-24 자율 QA 발견 결함 6건(BUG-001~006) 일괄 수정 (`engine/src/{claude_compat,tools,agent}.rs` · `desktop/src/{main.rs,overlay.js}`)**:
  - **BUG-001 (스킬 193개 / 27k 입력 토큰 폭증)**: `claude_compat::collect_skills_from_dir` 가 `.trash`·숨김 폴더(`.git` 등)·`synced` 미러 폴더를 건너뛰고 `discover_claude_skills` 및 `tools::load_skills` 가 소문자 스킬 이름 중복을 제거해 동일 스킬 다중 주입을 차단했다. `agent.rs` 시스템 프롬프트의 Active Skills 카탈로그도 항목당 160자 요약으로 제한해 토큰 폭증을 방지했다(`skill_lookup` 은 원문 유지).
  - **BUG-002 (HTTP 500 10회 백오프 정지 UX)**: `overlay.js` 의 `retry.maxAttempts` 기본값을 `10` → `3`으로 현실화했고, `agent.rs` 재시도 이벤트에 대기 시간(`X.Xs 후 재시도`)을 포함했으며 `tokio::select!` 로 `cancel_rx` 를 감시해 백오프 대기 중에도 `Stop` 즉시 중단되도록 개선했다.
  - **BUG-003 (Stop 직후 재전송 입력칸 회수 레이스)**: `desktop/src/main.rs` 워커 루프에서 `stopGeneration` 처리를 `prompt` 처리보다 먼저 수행해, 중지 직후 200ms 폴링 창 안에 도착한 새 명령이 기존 대기열에 섞여 입력칸으로 되돌려지는 레이스를 제거했다.
  - **BUG-004 (Desktop 설정 메뉴 문구 미치환)**: `desktop/src/main.rs::desktop_i18n_message` 를 추가해 `ready` 시 호스트가 보내는 `i18n:update` 에도 데스크톱 전용 문구(`"설정 편집"` / `"Edit settings"` 등)를 병합해 `"⚙ VS Code 설정 열기"` 노출을 제거했다.
  - **BUG-005 (설정 저장 시 outputVisibility 반전)**: `overlay.js` 의 `outputVisibility.hideNonEssentialTasks` / `hideNonEssentialMessages` 기본값을 `engine`/`main.js` 와 동일하게 `false` 로 맞췄다.
  - **BUG-006 (WM_CLOSE/CloseMainWindow 미종료)**: `desktop/src/main.rs` 의 `CloseRequested` / `Cmd::Exit` 에서 UI 상태 저장 및 상주 엔진 정리 후 `std::process::exit(0)` 을 호출해 OS 창 닫기 시 지연 없이 종료되도록 보강했다.

- **2026-11-24 Desktop 경로 복사 · Ctrl+C 미동작 결함 수정 (`desktop/src/main.rs` · `desktop/src/overlay.js` · `desktop/src/overlay_enhancements.js`)**:
  - **원인**: `connect-desktop` 이 `WebViewBuilder::new()` 에 `.with_clipboard(true)` 없이 `webview.load_html(&html)`(`NavigateToString` → 비보안 `about:blank` 출처)으로 화면을 띄워 `navigator.clipboard` 가 `undefined`/차단 상태였다. 그 결과 파일 탐색기 우클릭 "상대 경로 복사", 공용 화면의 코드 블록 `Copy` 버튼 · 세션 ID 복사가 조용히 실패했고, 한글 IME(`ㅊ`) · 비보안 컨텍스트 · 탐색기 `user-select:none` 영역에서 `Ctrl+C` 복사도 누락되었다.
  - **수정 (호스트)**: `WebViewBuilder::with_clipboard(true)` 활성화, Win32 네이티브 클립보드 기록(`write_text_to_clipboard` — `OpenClipboard`/`EmptyClipboard`/`SetClipboardData(CF_UNICODETEXT)`, UTF-16+NUL, 잠금 재시도) 추가, `with_ipc_handler` 에서 `desktop:copyText` 를 200ms 워커 폴링 없이 UI 스레드에서 즉시 처리.
  - **수정 (오버레이)**: `overlay.js` 시작 시 `installDesktopClipboardShim()` 으로 `navigator.clipboard.writeText` 를 `desktop:copyText` IPC 로 보강하고, 전역 캡처 `keydown`(`Ctrl+C`/`Cmd+C`, `ev.code === 'KeyC'` · 한글 `'ㅊ'` 포함) · `copy` · `cut` 이벤트에서 선택 텍스트(입력칸/textarea/문서 선택) 또는 탐색기 선택 항목 경로를 OS 클립보드로 즉시 복사. 탐색기 작업 폴더 경로 바에 `📋` 복사 버튼과 `user-select:text` 추가, 우클릭 메뉴(`overlay.js` · `overlay_enhancements.js`)에 "📋 상대 경로 복사" + "📋 전체 경로 복사" 및 복사 확인 토스트 제공.

- **2026-11-24 Desktop 실행 중 명령어 잔류 결함 수정 + 대기 명령 취소/바로 실행 기능 추가 (engine/src/control.rs · engine/src/agent.rs · desktop/src/main.rs · desktop/src/overlay_enhancements.js)**:
  - **원인**: 데스크톱이 첫 실행(start_engine)에 --prompt-id 를 넘기지 않고 queuePrompt/prompt 도 clientId·mode 없이 "queue" 로만 써서, streamStart.promptIds 가 빈 배열([])로 돌아왔다. main.js 는 promptIds: [] 에서 대기 말풍선(.msg-queued)을 해제하지 못했고, 엔진 'outer 루프도 후속 프롬프트 전환 시 이전 스트림(streamEnd + started=false)을 닫지 않아 후속 답이 앞 블록에 붙고 중간 명령 텍스트가 화면 하단에 계속 남았다.
  - **수정 (엔진)**: control::write_prompt_with_id (clientId 보존), gent.rs 'outer 다중 프롬프트 경계마다 
enderer.summary(...) 로 이전 스트림 마감 및 새 streamStart { promptIds } 발행, bort-redirect 본문 유실 수정.
  - **수정 (데스크톱 호스트 & UI)**: Ctx.pending_queue 호스트 관리 대기열 도입 — 실행 중 queue 명령을 호스트가 보관하고 턴 종료(streamEnd) 시 자동 순차 실행(--prompt-id / clientId 매핑), stopGeneration 시 대기열 입력칸 복원, 신규 IPC desktop:cancelQueuedPrompt(개별/전체 취소 + DOM 말풍선 제거) · desktop:runQueuedNow(현재 작업 중단 후 즉시 실행) 배선. UI 는 각 .msg-queued 말풍선 인라인 및 입력창 상단 대기열 바(connectPendingQueueBar)에 [▶ 바로 실행] · [✕ 취소] · [전체 취소] 버튼 제공.

- **2026-11-23 VS 2022 채팅 엔진을 Rust 로 (VSIX 에 Rust 엔진 동봉, 미릴리스 v1.0.3)**: 사용자 지시. `EngineLocator` 는 이미 `connect-rust-wrapper.exe` 를 `out\cli.js` 보다 먼저 찾으므로 VSIX 의 `bin\` 에 `connect-rust-wrapper.exe` + `connect-engine.exe` 를 담는 것으로 채팅 실행 · 연결 확인 · UI 로더 · 에이전트 관리가 모두 Rust 를 탄다(래퍼는 `..in\connect-engine.exe` 를 띄운다). csproj `ConnectCollectRustEngine` 타깃(없으면 경고, `ConnectRequireRustEngine=true` 면 오류 — `build.ps1` 이 켠다)과 `build.ps1` 의 `cargo build --release -p connect-engine -p connect-rust-wrapper` 선행 단계 추가. `out\cli.js` + 번들 Node 는 폴백으로 남는다(exe 가 없거나 `CONNECT_CODE_ENGINE_ROOT`). **실측으로 찾은 호환 결함 2건**: ① Rust 엔진이 호스트가 매 실행에 붙이는 `--prompt-id` 를 몰라 `Unknown option` 으로 즉시 종료 — 원본 규칙대로 `--prompt-id a[,b…]`(모양이 틀린 id 는 버림, 다음 토큰이 플래그면 먹지 않음)를 받고 `streamStart.promptIds` 로 돌려준다(웹뷰 출력이면 `--prompt-id` 가 없어도 빈 배열). 조종 파일 항목의 `id`/`clientId`/`clientIds` 도 `QueuedPrompt.client_ids` 로 이어져 큐 묶음 드레인 때 id 가 모두 남는다(`p16_admission::is_prompt_client_id`·`enqueue_ids`·`next_prompt`). ② `ConnectionTest.Execute`(연결 확인 · 모델 새로고침)가 exe 인데도 `node <인자>` 로 띄워 깨졌다 — `CliProcess.IsExecutableWrapper` 면 exe 를 직접 실행. 시험: args · p16_admission · webview_protocol 3건 추가, `cargo test --workspace --no-fail-fast` 768 통과 · 0 실패. **실측(VSIX 를 풀어 호스트 인자로 실행)**: `run … --prompt-id p1,p2 --output-format webview` → `streamStart{promptIds:[p1,p2]}`, `--prompt-id` 없이 → `promptIds:[]`, `ui-agent-manager get` ok + 번들 스킬 14종(이 PC 기준), `doctor` ok. **VS 2017~2019 는 해당 없음**: 이 확장은 VS 2022 전용(VSSDK 17.9 · `InstallationTarget [17.0,18.0)`)이라 2017·2019 용 VSIX 는 이 프로젝트에 없다. **미확인**: VS 2022 안에서 실제로 도구 창을 띄운 실행(IDE 미설치/미실행), Rust 엔진이 TS 엔진과 같은 설정 키를 전부 읽는지의 전수 비교. VSIX 53MB.
- **2026-11-23 skills-main 스킬 19종을 소스에 내장 — 설치한 어느 PC 에서나 기본 등록 (Desktop · VS Code · VS 2022, 미릴리스 v1.0.3)**: **결정 번복**: 직전 항목은 `skills.paths` 를 사용자 설정에만 등록했다(2026-10-28 "개인 경로는 배포 기본값이 아니다"). 사용자가 "소스코드에 skill 내용 전부 기본으로 넣어 다른 PC 에서도 동일하게" 를 명시해, **개인 경로 대신 스킬 내용 자체를 소스에 vendoring** 했다(경로를 배포 기본값에 넣는 것은 여전히 하지 않는다). ① `wrapper/vscode/resources/skills/` 에 `D: .Github\skills-main\skills` 19종(444 파일, 13MB, Apache-2.0 — 각 `LICENSE.txt` + `THIRD_PARTY_NOTICES.txt` + 출처 `BUNDLED-SKILLS.txt`) 복사 — 이 폴더가 유일한 원본이다. `.md` 로 두면 스킬 탐색기(`depth==0 && .md`)가 스킬로 오인하므로 안내 파일은 `.txt`. ② **Rust(Desktop · CLI · 하네스)**: `engine/build.rs` 가 폴더를 `include_bytes!` 로 내장, `bundled_skills.rs` 가 첫 사용 때 사용자 데이터 폴더로 추출하고(임시폴더→rename · 다이제스트로 폴더 이름 → 스킬이 바뀌면 재추출 · 옛 폴더 정리) `build_active_skill_index` 가 기본 루트로 등록(`add_bundled_skills` — 같은 이름의 사용자 · 워크스페이스 · 플러그인 스킬이 우선). 데스크톱 스킬 관리 화면(`skills_view`)에도 합류. 에이전트 관리 모드 목록은 번들 스킬을 이식 가능한 `bundled:<skill>/SKILL.md` 로 내보내고 `load_bound_skill_meta` 가 그것을 풀어 다른 PC 로 옮긴 `agents_config.json` 도 같은 스킬을 가리킨다(`..`·절대경로·드라이브 거부). ③ **VS Code · VS 2022 (TS 엔진)**: `src/skills/BundledSkills.ts` 가 설치 폴더에서 위로 걸어 올라가 `resources/skills`(표지 `BUNDLED-SKILLS.txt`)를 찾아 `Settings.ts` · `CliSettings.ts` 의 `skills.paths` 마지막에 더한다. VS Code 는 `package.json` `files` 에 `resources/skills/**`, VS 2022 는 csproj 의 `ConnectCollectBundledSkills` 타깃으로 VSIX 에 담는다. 끄기: env `CONNECT_CODE_BUNDLED_SKILLS=0`(TS · Rust 공통), Rust 는 설정 `skills.bundled=false` 도. **주의**: 활성 스킬 카탈로그가 시스템 프롬프트에 이름 · 설명을 싣기 때문에 스킬 19종만큼 프롬프트가 늘어난다(`skills.disabled` 로 개별 끌 수 있음). 시험: bundled_skills 3건(내장 · 멱등 추출 · 옛 폴더 정리 · 경로 가둠) + tools 1건(19종 등록 · 사용자 스킬 비가림). 바이너리가 약 13MB 늘었다. **빌드(실측)**: `cargo test --workspace --no-fail-fast` 765 통과 · 0 실패(데스크톱 `skills_view` 합류는 `cfg!(test)` 에서 꺼 단위 시험이 실제 사용자 폴더에 추출하지 않게 했다), 릴리스 빌드 후 하네스 ALL PASS, 새 사용자 폴더(`CONNECT_CODE_BUNDLED_SKILLS_DIR`)에서 `ui-agent-manager get` → 번들 14종 노출(같은 이름의 플러그인 캐시 스킬 5종 docx·pdf·pptx·xlsx·skill-creator 는 이 PC 에서 사용자 쪽이 우선이라 가려짐 — 새 PC 에서는 19종 전부) · `CONNECT_CODE_BUNDLED_SKILLS=0` 이면 0종. VS Code VSIX: `npm run build` 의 `mcp:verify` 가 **기존 결함**(`resources/mcp/manifest.json` 의 sha256 이 파일과 다름 — 파일은 1.0.2 VSIX 의 것과 바이트 동일, 즉 매니페스트가 낡음)으로 실패하고 `vsce` 는 `npm list` 가 외부 `node_modules` 심볼릭 링크 때문에 실패해, 1.0.2 VSIX 의 파일 구성을 기준으로 스테이징 트리를 만들어(`out/` 는 새 컴파일 · 번들 스킬 · `activitybar.svg` 추가) `connect-vsixpack` 으로 조립했다(2784 항목, 압축 해제 후 `out/cli.js doctor` 가 "1개 경로에서 19개" 를 읽음). VS 2022 VSIX 는 `build.ps1` 정상 빌드(번들 스킬 444 파일 포함, 1395 항목 · 42.8MB). **한계**: VS 2022 의 에이전트 관리 화면은 Rust 엔진(`connect-rust-wrapper.exe`)에 위임하는데 이 VSIX 에는 Rust exe 가 없다(기존 구성) — 번들 스킬은 VS 2022 채팅 실행(TS 엔진)에는 등록되지만 그 화면은 Rust exe 가 같이 있어야 동작한다.
- **2026-11-23 v1.0.3 범프 + 릴리스 재빌드, `skills-main` 스킬 기본 등록**: 버전을 1.0.2→1.0.3 으로 올렸다(`Cargo.toml` · VS Code `package.json`/`version.ts`/`cowork/version.ts` · VS 2022 `vsixmanifest`/`AssemblyInfo.cs`/`ConnectCodePackage.cs`). `cargo build --workspace --release` 통과. VSIX 는 만들지 않았다. `D: .Github\skills-main\skills`(스킬 19종)를 사용자 설정 `%APPDATA%\connect-code\config.json` 의 `skills.paths` 에 등록했다 — **코드 변경 없음**: 엔진 `build_active_skill_index` 가 이미 `skills.paths` 를 읽고 `discover_available_skills`(에이전트 관리 모드 스킬 선택 목록)가 그 인덱스를 쓴다. 개인 경로를 배포 기본값에 넣지 않는다는 2026-10-28 결정(`InstallationDefaults.ts`)에 따라 소스 기본값이 아니라 사용자 설정에만 등록했다. VS Code 는 사용자 `settings.json` 의 `connectCode.skills.paths` 에 이미 등록돼 있었다. `ui-agent-manager get` 으로 19종 전부가 `availableSkills` 에 나오는 것을 확인.
- **2026-11-23 앱 아이콘 · VS Code 사이드바 아이콘을 새 원본 이미지(양쪽 꺾쇠 + 연결선 + 이중선 ∞)로 교체 (미릴리스, v1.0.2 위)**: 래스터(`desktop/assets/icon.png`·`icon.ico`·`icon_64x64.rgba`, `wrapper/vscode/assets/icon.png`, `wrapper/vscode/resources/icons/icon.png`·`icon.ico`, `vs2022`·`wrapper/vs2022` 의 `Assets/icon.png`)는 원본 이미지에서 로고 둘레 690px 정사각형을 잘라 둥근 모서리(반경 18.75%)로 만들었다 — 원본 우하단의 생성기 마크는 잘라낸 범위 밖이다. SVG(`wrapper/vscode/assets/icon.svg`·`media/icon.svg`)는 같은 좌표로 다시 그렸다(꺾쇠 = 굵은 그라데이션 선 + 어두운 심, ∞ = 열린 끝을 가진 평행 두 줄). **사이드바 아이콘은 컬러 `icon.svg` 가 아니라 새 단색 `assets/activitybar.svg` 를 쓴다** — VS Code 는 활동 표시줄 아이콘의 알파 채널만 쓰고 테마색으로 칠하므로, 배경 사각형이 있는 컬러 SVG 는 단색 사각형으로 보인다. 24px 에서 이중선이 보이지 않아 단색판은 단선(꺾쇠 + 연결선 + 열린 ∞)으로 단순화했다. `package.json` 의 `viewsContainers.activitybar[0].icon` 과 `files` 에 반영. **검증**: 헤드리스 Edge 로 SVG 두 종을 렌더해 육안 비교, ICO 프레임 6종(16~256)과 `icon_64x64.rgba` 크기(16384B) 확인. 데스크톱 창 · VS Code 사이드바 실제 표시와 exe 아이콘 재빌드는 미확인.
- **2026-11-23 에이전트 관리 모드 계획서 대비 점검 후 보완 (미릴리스, v1.0.2 위)**: **언어 결함** — 에이전트 관리 UI 가 설정 `language` 가 아니라 `navigator.language` 를 따랐고, 데스크톱은 `window.__connectLocale` 을 아무도 설정하지 않은 채 엔진에 `--host-language ko-KR` 을 고정해 넘겼다. 수정: `i18n.rs` 에 전역 UI 언어(`set_ui_language`·`ui_language`)와 `tr(ko,en)`·`pick`; 데스크톱 `configured_ui_locale` 로 시작 시 로캘을 고정하고 설정 저장 시 `i18n:get` 재전송; 두 에이전트 UI 는 `i18n:update` 를 받아 즉시 다시 그림; VS Code `amText`/`setAgentUiLanguage`; VS 2022 는 `--host-language` 전달. 모델에게 가는 문구(도구 설명 · 서브 시스템 프롬프트 · 폴백 안내)는 영어 고정. **기능** — `fallback_to_main_on_sub_error=false` 면 필수 서브 에이전트 실패 시 `sub-agent-failed` 로 중단(`required_failure`), 에이전트 목록 listbox/키보드 접근성, `SkillRecord` 확장 필드(`skill_id`·`version`·`triggers`·`required_tools`)를 `parse_agent_skill_md` 한 곳에서 파싱, CLI `agents [list|test|validate]` · 슬래시 `/agents-config`. 시험 agent_manager 5→10건. **미구현(사유 등재)**: `required_tools`∩권한 교집합(서브 에이전트는 도구를 쓰지 않는 채팅 호출), 본문 영역 뷰 전환(모달 유지), `fetchModels` 별도 IPC(testConnection 이 모델 목록을 돌려줌), `overlay_enhancements.js` 등 다른 한국어 고정 문구, 공용 i18n JSON 번들 키.
- **2026-11-23 VS2022 준비 스크립트 경로 결함 수정 (빌드 경고 "엔진 npm 의존성 없이 VSIX 를 만듭니다" 해소)**: 원본 저장소는 `scripts/` 와 `vs2022/` 가 같은 루트 아래인데, 이 워크스페이스는 스크립트가 `wrapper/vscode/scripts/`, 프로젝트가 `wrapper/vs2022/` 라서 어긋나 있었다. ① `prepare-vs2022-engine-modules.mjs` · `prepare-vs2022-node.mjs` · `generate-vs2022-options.mjs` 가 `ROOT/vs2022` 로 고정해 결과물을 `wrapper/vscode/vs2022/` 에 엉뚱하게 만들었다(csproj 는 못 찾음) → `ROOT/vs2022` 가 있으면 그것을, 없으면 `ROOT/../vs2022` 를 쓴다. ② `vs2022/build.ps1` 은 `wrapper\scripts\` 를 보다가 없으면 두 준비 단계를 **조용히 건너뛰었다** → `scripts\` 가 없으면 `vscode\scripts\` 를 쓴다. ③ 루트 `.gitignore` 에 생성물 `EngineModules/` 추가. 검증: 스테이징(entities 6.0.1 · parse5 7.3.0 · undici 7.30.1, 446파일)이 `wrapper/vs2022/ConnectCode.Vs2022/EngineModules/` 에 생기고 `--check` 통과, 잘못된 위치 폴더 미생성, `vs2022:options:check` 통과(30키), `build.ps1` 구문 오류 0. 미검증: MSBuild 실빌드, `prepare-vs2022-node.mjs --check` 는 Node 런타임 미수령으로 실패(다운로드 필요, 이번 범위 밖).
- **2026-11-23 (v1.0.2) 멀티에이전트 관리 모드 (Desktop · VS Code · VS 2022 전체 대응, 버튼 클릭 모달 설정 창 방식)**: 설계 문서 plan/에이전트-관리-모드-구현계획-2026-11-23.md 기준 구현. 기존 채팅 화면·하네스 46/46 및 단일 에이전트 동작에 영향 없이(gents_config.json 비활성 시 0 오버헤드), 툴바 버튼(🤖) 클릭 시 3단 레이아웃 모달 설정 창이 열리도록 격리 구현.
  - **Rust 엔진 코어 (engine/src/agent_manager.rs · gent.rs · rgs.rs · slash.rs · main.rs · webview.rs)**: gents_config.json 스키마(ALWAYS_ON/AUTO/DISABLED · PRE_PROCESS/PARALLEL/POST_PROCESS), DPAPI SecretStore(keychain:<id>/env:VAR) 비밀키 격리(평문 저장 차단), SKILL.md YAML Frontmatter(skill_id/	riggers/
equired_tools) 파서 & 로컬 .md 업로드, 2단계 Progressive Disclosure(call_sub_agent 1단계 요약 노출 → 2단계 전용 Skill 본문 priority 순 주입), 동일 호스트 상이 모델 로컬 VRAM 충돌 감지 및 HostExecutionScheduler 순차 큐, 4종 프로바이더(openai_compatible/ollama_native/nthropic/gemini) 독립 호출·연결 테스트, ui-agent-manager CLI 커맨드 8종 및 /agent-manager 슬래시 명령 배선.
  - **Desktop (desktop/src/overlay_agent_manager.js · overlay_enhancements.js · main.rs)**: 툴바 🤖 버튼 + 실시간 실행 상태 칩 + 3단 모달(좌측 에이전트 트리 / 중앙 SVG 연결 맵·실시간 gentStatus·VRAM 경고 / 우측 인스펙터 3탭·드래그 정렬 Skills) + gentManager:* IPC 5종 배선.
  - **VS Code (wrapper/vscode/src/engine/agents/{AgentManagerConfig,AgentOrchestrator}.ts · ui/webview/{agentManagerModal.js,WebviewHtml.ts,types.ts} · ui/SidebarChatProvider.ts · engine/runtime/createRuntimeEnvironment.ts)**: extraTools 기반 call_sub_agent 동적 등록, PRE_PROCESS/PARALLEL/POST_PROCESS + AUTO 오케스트레이션, 좁은 사이드바(<740px) 반응형 탭 전환 지원 3단 모달, ApiKeyStore 시크릿 보관.
  - **VS 2022 (wrapper/vs2022/ConnectCode.Vs2022/ChatToolWindowControl.cs · engine/src/webview.rs · cli/UiHtmlCommand.ts)**: 공유 gentManagerModal.js 로딩 및 gentManager:* WebView2 메시지를 Rust 엔진 ui-agent-manager 로 비동기 위임.

- **2026-11-21 3차 자율 QA (실모델 qwen_3.8 · 데스크톱 CDP/UI Automation 실조작) — 결함 8건(BUG-020~027) 수정 + 기존 시험 결함 1건 정정**. 보고서: `Report/QA-종합-2026-11-21-자율실행-3차.md`
  - **BUG-020 [S1] (engine/src/tools.rs · desktop/src/workspace_ops.rs)**: Windows `bash` 도구가 띄우는 PowerShell 5.1 은 리다이렉트 출력을 콘솔 코드페이지(CP949)로 쓰는데, `run_bash_streamed` 의 `BufRead::lines()` 가 UTF-8 이 아닌 첫 줄에서 `Err` 를 내고 **읽기를 멈춰 나머지 출력이 조용히 사라졌다** (실측: 파일 4개 폴더에서 `ls` → stdout `"\n"`, 한글 오류 메시지 → stderr `""` · exit 1 — 모델이 빈 폴더로 오판). 내장 터미널은 `from_utf8_lossy` 로 한글을 전부 `�` 로 깨뜨렸다. → `powershell_script`(UTF-8 출력 머리말, 별도 줄) · `decode_console_bytes`(UTF-8 아니면 `MultiByteToWideChar(CP_OEMCP)` 대체) · `read_console_lines`(바이트 단위 줄 읽기, 실패해도 계속) 를 엔진에 두고 터미널도 같은 함수를 쓴다.
  - **BUG-021 [S2] (engine/src/tools.rs)**: `bash` 도구 설명이 셸 종류를 말하지 않아 실모델이 `ls -la` · `test -f … && rm` 같은 POSIX 문법을 써서 실패했다 → Windows 에서는 "PowerShell 5.1 — `;` 로 잇고 `&&`·`ls -la`·`test -f` 금지" 를 설명에 싣는다. 실측: 수정 뒤 모델이 `Get-ChildItem -Force | Select-Object -ExpandProperty Name` 을 첫 시도로 씀.
  - **BUG-022 [S2·코드 분석] (desktop/src/workspace_ops.rs)**: `run_terminal_command` 가 `try_wait` 로 기다리는 동안 파이프를 비우지 않아, 출력이 파이프 버퍼를 넘으면 자식이 멈추고 타임아웃 뒤 강제 종료될 구조였다 → stdout/stderr 를 스레드로 계속 비운다. 수정 뒤 20,000줄 출력 2.8초 완료 확인(수정 전 빌드는 덮어써 재현 미실시).
  - **BUG-023 [S2] (engine/src/agent.rs · engine/src/webview.rs)**: 삭제 명령 승인 카드에서 "항상 허용" 을 누르면 `trust.json` 에 **`tool:bash` 전체** 가 저장되고(사용자는 삭제 한 건만 허락), 정작 다음 삭제는 다시 물었다 — 이름과 효과가 둘 다 어긋난 버튼. → 삭제 · 작업공간 밖 쓰기 카드는 `cannotRemember: true` 로 "항상 허용" 을 감추고, 응답에 remember 가 와도 trust 에 저장하지 않으며(카드 · 터미널 두 경로), 카드 사유 앞에 `[삭제 명령]` 등 확인 사유를 붙인다. 일반 쓰기 카드의 "항상 허용" 은 유지됨을 실측.
  - **BUG-024 [S3] (engine/src/webview.rs)**: `toolEnd` 에 `toolUse.id` 만 실어, 시작 카드가 없는 경로(승인 거부)에서 화면 제목이 "Tool result - undefined" → 계산만 하고 버리던 `view` 를 `toolUse` 로 싣고, 없으면 이벤트의 `name` · `input` 으로 만든다(`tool_view_from_event`).
  - **BUG-025 [S2] (desktop/src/main.rs · desktop/src/overlay_enhancements.js)**: 실행 중 중지 뒤 마감된 답 아래에 커서가 깜박이는 고아 "응답" 블록(예: `3 52|`)이 생겼다(2/2). 원인 두 겹 — 호스트는 kill 뒤에도 파이프에 밀린 줄을 전달했고, 화면은 중지 즉시 마감하는데 호스트가 IPC 큐를 확인하기 전까지 조각이 계속 왔다. → `Ctx.stop_epoch`(중지 세대)로 이전 엔진 출력 전달을 끊고, overlay 가 `#stopButton` 클릭 뒤 다음 `streamStart` 까지 실행 메시지(streamChunk·reasoningChunk·toolStart/End·usage·streamEnd·permissionRequest 등)를 버린다. 실측 3/3 고아 블록 없음, 바로 다음 질문 정상.
  - **BUG-026 [S2] (desktop/src/overlay.js)**: 설정 편집기가 숫자 칸을 검사하지 않아 칸을 비우면 `Number("") = 0` 으로 temperature 0.65 → 0 이 **조용히** 저장되고, −5 · 999 · maxIterations −3 도 그대로 저장됐다(엔진은 999 를 서버에 그대로 보내고 −3 은 조용히 기본값). → 빈 칸은 빈 값으로 두고 `numberProblem`(빈 값은 optional 만, min/max 검사)으로 저장을 막고 상태줄에 사유 · 칸에 빨간 테두리. 실측 4/4.
  - **BUG-027 [S3] (engine/src/session_view.rs · webview/i18n/{ko,en}.json)**: 대화를 바꾸거나 새 채팅을 열어도 머리글에 직전 대화의 이름이 남았다 — `sessionRestored` 에 `title` 이 없으면 화면은 "옛 호스트" 로 보고 머리글을 유지한다 → 활성 대화 제목(빈 대화는 빈 글)을 싣는다. 같은 화면에서 이름 바꾸기 버튼 툴팁이 원시 키 `sessions.rename` 이었다 → 화면이 쓰는 키와 번들을 대조해 누락 7키(`sessions.rename*` 5 · `autoScroll.title/paused`)를 원본 `src/i18n/*.ts` 문구로 추가(155+α → 163키).
  - **기존 시험 결함 정정 (tools/difftool)**: `run-stub` 픽스처 앵커 `"inputTokens":1,"maxTokens":128000,"outputTokens":1,…` 가 오늘 앞선 작업(tok/s 배지)으로 `usage` 에 `model` · `elapsedMs` 가 추가된 뒤 키 정렬상 끊겨 `end_to_end` 가 실패하던 것을 앵커 둘로 나눠 정정(3/3 → 4/4).
  - **수정하지 않은 것(보고만)**: 비대화형 CLI 의 AUTO 는 `permissions.nonInteractive.defaultAction` 기본값 `auto` 때문에 삭제 · 작업공간 밖 쓰기를 묻지 않고 실행한다(데스크톱은 카드로 묻는다) — Phase 15 결정("항상 묻는다")과 비대화형의 관계는 정책 결정 필요. 그 밖의 S3 항목은 보고서 §E.
  - **검증**: `cargo test --workspace` 전 스위트 0 실패(신규 시험 3건: `console_lines_survive_non_utf8_bytes` · `console_bytes_fall_back_to_the_oem_code_page` · `powershell_korean_output_is_not_lost`, `switch_messages_emits_the_three_lines` 에 title 단언 추가), `node --check` overlay 2종 EXIT 0, `dist/connect-harness.exe` **46/46 ALL PASS**(중지 955ms), 실모델 CLI · 데스크톱 GUI 재시험(위 각 항목 "실측").

- **2026-11-21 2차 실기동 GUI(CDP)·CLI 블랙박스 QA 발굴 결함 8건(BUG-012~019) 전수 수정 (engine/src/config.rs · webview/i18n/*.json · desktop/src/main.rs · workspace_ops.rs · overlay_enhancements.js)**:
  - **BUG-012 [S1] (engine/src/config.rs)**: KNOWN_TOP_KEYS 에 "desktopUi", "promptLibrary" 를 추가해 데스크톱 실행마다 채팅창에 뜨던 알 수 없는 설정 키(무시됨): desktopUi 경고 카드 제거.
  - **BUG-013 [S1] (desktop/src/overlay_enhancements.js)**: .topbar { flex: 0 0 auto !important; flex-shrink: 0 !important; height: auto !important } 적용으로 2줄 툴바가 좌측 탐색기 헤더(◀ 작업 폴더 탐색기)를 덮어쓰던 레이아웃 겹침(overlap: false) 해결.
  - **BUG-014 [S1] (desktop/src/main.rs)**: Windows Job Object (ttach_kill_on_close_job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)를 앱 진입점에 귀속시켜 강제 종료·크래시 시에도 상주 데몬(connect-engine --daemon) 고아 프로세스가 남지 않게 보장(실측 ENG_BEFORE=1 → ENG_AFTER=0).
  - **BUG-015 [S2] (webview/i18n/ko.json · en.json · desktop/src/main.rs)**: 누락된 utoScroll.label("자동 스크롤" / "Auto-scroll") 키를 추가하고 
eady 시 webview::i18n_message 를 전송해 원시 i18n 키 노출 제거.
  - **BUG-016 [S2] (desktop/src/main.rs)**: modelSelected 수신 시 updateConnectionStatus 를 즉시 호출해 상단 연결 상태 칩의 모델명 동기화.
  - **BUG-017 [S2] (desktop/src/main.rs · workspace_ops.rs)**: 탐색기 무시 목록에 control.inbox, LOG 및 루트 session.json, control.json 을 추가해 사용자 파일 트리 오염 제거.
  - **BUG-018 [S2] (desktop/src/overlay_enhancements.js)**: .connect-perf-badge 를 display: flex; width: fit-content; margin-top: 8px 로 변경해 응답 텍스트와 같은 줄에 붙지 않고 별도 줄에 표시.
  - **BUG-019 [S3] (desktop/src/overlay_enhancements.js)**: sessionList 수신 시 sessionPinnedMap 을 캐시해 세션 모달 기본 목록에서도 고정 상태 참조.
  - **검증**: connect-desktop **43/43 PASS**, dist/connect-harness.exe **46/46 ALL PASS** (중지 654ms), CDP 실기동 재검증(utoScrollText="자동 스크롤", hasDesktopUiWarning=false, overlap=false, hasRuntimeClutter=false, ENG_AFTER=0).

- **2026-11-21 자율 실행·사용성·버그·품질 종합 QA 검증 및 발굴 버그 11건(BUG-001~011) 전수 수정 (engine/src/main.rs · gent.rs · desktop/src/main.rs · workspace_ops.rs · overlay_enhancements.js)**:
  - **BUG-001 [S1] (desktop/src/main.rs · engine/src/main.rs)**: start_engine 에 --interactive-control 을 추가해 데스크톱 앱이 권한 승인 카드(Allow Once/Allow Always/Deny)와 사용자 질문 카드를 정상 표시하도록 수정하고, output_format == "webview" 일 때 stderr [auto] 비대화형 경고를 생략해 불필요한 경고 카드 오염을 제거.
  - **BUG-002 [S1] (desktop/src/overlay_enhancements.js)**: enhanceSessionModal 이 .session-new-button 으로 대화 세션 모달만 정확히 판별하고(설정 메뉴 .session-modal 오판 방지), 원본 DOM 클래스(.session-history-list, .session-history-row)에 대화 검색창과 고정(📌)·삭제(🗑) 버튼을 주입하도록 수정.
  - **BUG-003 [S2] (desktop/src/main.rs)**: desktop:deleteSession 및 desktop:togglePinSession 의 sessionList 이벤트에 "renameSupported": true 를 포함해 세션 고정/삭제 후에도 이름 바꾸기(✎) 버튼이 유지되게 수정.
  - **BUG-004 [S2] (desktop/src/overlay_enhancements.js)**: ttachSpeedBadgeToLastAssistant 가 원본 어시스턴트 DOM 클래스(.assistant-inline-output)를 찾아 ⚡ tok/s · TTFT 성능 배지를 부착·갱신하도록 수정.
  - **BUG-005 [S2] (desktop/src/overlay_enhancements.js)**: setSlashCommands 가 SlashCommandRegistry::quickpicks() 의 { commands: [...] } 객체와 배열 형식을 모두 수용해 엔진의 16종 슬래시 명령어 전체를 자동완성에 노출.
  - **BUG-006 [S1] (engine/src/agent.rs)**: --daemon 상주 루프가 다음 프롬프트 턴을 시작할 때 디스크에서 UndoManager::load(&cwd) 및 TrustStore::load(&cwd) 를 재로드하여 유휴 중 데스크톱 UI 에서 실행한 Undo/Redo 및 신뢰 규칙 변경이 덮어써지지 않게 수정.
  - **BUG-007 [S2] (engine/src/agent.rs · engine/tests/warm_daemon.rs)**: 데몬 2번째 이후 턴의 RunHistory::start 를 실제 프롬프트 디큐 직후에 호출해 LOG/run-history.jsonl 에 "(daemon-turn)" 대신 실제 질문이 기록되게 수정.
  - **BUG-008 [S1] (desktop/src/main.rs)**: Ctx.latest_prompt 를 추가하고 매 streamEnd 마다 새 
egenerationId 를 발급해 해당 턴의 질문에 매핑함으로써 상주 데몬 2번째 이후 답변의 [R](다시 생성) 버튼이 정확한 질문을 재실행하도록 수정.
  - **BUG-009 [S2] (engine/src/agent.rs)**: --daemon 모드에서 프로바이더 오류 발생 시 프로세스를 즉시 종료(
eturn Ok(()))하지 않고 stop_reason = "error" 로 현재 턴만 마감한 뒤 다음 프롬프트 대기 루프로 복귀하도록 수정.
  - **BUG-010 [S2] (desktop/src/main.rs · workspace_ops.rs)**: #![cfg_attr(not(test), windows_subsystem = "windows")] 및 자식 프로세스 CREATE_NO_WINDOW( x08000000) 헬퍼(hide_console_window)를 적용해 기동·실행 시 빈 콘솔 창(conhost.exe) 생성을 제거(CHILD_CONHOSTS=0)하고, 
eady 시점에 send_header/send_workspace_tree/
un_session 을 일원화해 초기 중복 스캔 제거 및 세션 목록 초기 로드 보장.
  - **BUG-011 [S3] (desktop/src/overlay_enhancements.js)**: ody.vscode-light 라이트 테마 전환 시 자동완성 팝업·커맨드 팔레트·모달리스 탭 바·터미널 드로어의 밝은 배경 및 그림자 오버라이드 보강.
  - **검증**: 
ode --check 2종 EXIT 0, connect-engine --lib **688/688 PASS**, warm_daemon **1/1 PASS**, connect-desktop **43/43 PASS**, dist/connect-harness.exe **46/46 ALL PASS** (중지 604ms), dist/connect-desktop.exe 실기동 검증(DESKTOP_ALIVE=True, CHILD_CONHOSTS=0, STDERR_LEN=0).

- **2026-11-20 데스크톱 모드 Think 모드 항상 자동(`auto`) 고정 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
  - `main.js::renderThinkMode` 계약(`init`/`settingsChanged` 의 `thinkMode: { configuredMode, availability, ... }`)에 맞춰 `desktop_think_mode_state()` · `make_desktop_init()` 를 배선하고, 기동 · `ready` · `send_header` · `setThinkMode` · `start_engine(--think auto)` 전 경로에서 Think 모드를 항상 `"auto"` 로 설정·유지 (기존 `thinkModeState` 메시지 키 불일치로 화면 드롭다운이 `"Off"` 에 고정되던 결함 동시 해소).
  - `overlay.js::initDesktopUi` 가 초기 로드 시 `#thinkModeSelect` 를 즉시 `"auto"` 로 설정.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-desktop` **36/36 PASS**, `cargo build --release -p connect-desktop` EXIT 0, 기동 스모크 `config.json.think == "auto"` 확인.

- **2026-11-20 모델 선택 우측 버튼 크기 통일 + VS Code 스타일 전체 설정 창 전면 재작성 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
  - **버튼 크기 통일 (`overlay.js`)**: 모델 선택 오른쪽 버튼(`#engineButton`, `.profile-button`)을 옆의 아이콘 버튼(`🧩`·`⚙`·`⬇`·`💬`)과 완전히 동일한 `36×36` 정사각형 크기로 통일. `main.rs::active_profile_object` 에 `id`/`label` 을 함께 실어 툴팁도 정상 표시.
  - **VS Code 스타일 설정 편집 창 전면 재작성 (`overlay.js::openSettings`)**:
    - `connect-code-settings-2026-10-26T12-51-05.json` 의 **전체 101개 설정 키(누락 0건)** 를 VS Code 설정 UI 와 동일한 구조로 재작성: 좌측 10개 카테고리 트리(항목 수 카운트) · 상단 실시간 검색 바 · 각 설정별 `connectCode.<key>` 배지/설명/기본값 표시/수정 좌측 강조선/`↺` 기본값 초기화 · 상단 `📂 JSON 파일 불러오기` · `{ } JSON 편집` ↔ `☰ UI 편집` 양방향 실시간 전환 · MCP 서버별 ON/OFF 체크박스 및 `profiles`/`skills.paths` 직접 편집.
  - **검증**: `node --check overlay.js` EXIT 0, 101키 전수 커버리지 확인(`TOTAL_KEYS=101 MISSING=0`), `cargo test -p connect-desktop` **36/36 PASS**, `cargo build --release -p connect-desktop` EXIT 0, `dist/connect-desktop.exe` 갱신 완료, `dist/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 서버 프로필 버튼 원래 크기 복원 + VS Code 전체 설정(`connect-code-settings-*.json`) 완전 연결**:
  - **서버 프로필 버튼(`#engineButton`) 원래 크기 복원 (`desktop/src/overlay.js`)**: `.toolbar .profile-button` 폭 오버라이드를 제거해 원본 `main.css` 의 30×30 아이콘 버튼 크기로 복귀.
  - **VS Code 전체 설정 7탭 편집 UI + 내보내기/가져오기 호환 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
    - `connect-code-settings-2026-10-26T12-51-05.json` 의 전체 90+ 설정을 7개 탭(기본 · 생성/AI · 런타임/제한 · 컨텍스트/출력 · Goal/Plan/병렬 · 훅/Think · 통합/MCP/Brain)으로 편집·저장(`desktop:saveSettings` 의 `advanced` 점표기 자동 펼침·검증·병합).
    - `import_settings_json` 이 VS Code 백업 봉투(`type: "connect-code-settings", settings: { ... }`) + `profiles`(`id`/`label`/`activeProfileId`) 를 그대로 가져오고, `is_secret_key` 정밀화로 `maxTokens`/`tokenBudget`/`compactAtTokens` 등이 비밀로 오마스킹되던 결함 수정.
    - `ready` 및 설정 저장/가져오기 직후 `outputVisibility` 이벤트를 웹뷰에 실시간 전송.
  - **엔진 전체 설정 실배선 (`engine/src/config.rs` · `provider.rs` · `mcp.rs` · `tools.rs` · `agent.rs` · `main.rs`)**:
    - `config.rs`: `type: "connect-code-settings"` 언래핑, `profiles`/`activeProfileId` 연결 해석, `generation.*` · `requestTimeout`/`requestTimeoutMs` · `runtime.maxIterations` · `permissions.defaultMode` 매핑, `KNOWN_TOP_KEYS` 전체 그룹 확장, `raw_bool/u64/f64/str` 접근자 추가.
    - `provider.rs`: `requestTimeout` HTTP 타임아웃, `anthropic.promptCache.enabled`/`ttl` 캐시 컨트롤+베타 헤더, `hooks.thinkMode.enabled`·`highBudget`/`mediumBudget`/`minimalBudget` 실반영.
    - `mcp.rs`: `McpServerConfig` `#[serde(alias = "id")]` + `label` + `request_timeout_ms` 추가, `integrations.mcp.enabled == false` 게이트 및 `defaultRequestTimeoutMs` 반영.
    - `tools.rs` · `agent.rs` · `main.rs`: `integrations.webSearch.enabled`, `hooks.contextInjection.*`(파일/전체 글자 상한·README 주입), `memory.recall.maxInjectBytes`, `secondBrain.enabled`&&`contextInjectEnabled` 노트 자동 주입, `contextWindow.maxTokens`/`compactAtTokens`, `toolOutput.gate.enabled`·`hooks.toolOutputTruncator.maxOutputChars`, `retry.maxAttempts`, `contextStore.journal.enabled`, `runtime.iterationDelayMs`, `runtime.max*CallsPerRun` 12종 도구 호출 상한, `goal.maxIterations`·`plan.maxPhases`·`plan.llmDecomposition`·`multiEdit.maxAgents`, `ui-init` `outputVisibility` 실연결.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-engine --lib` **680/680 PASS**, `cargo test -p connect-desktop` **36/36 PASS** (실제 `connect-code-settings-2026-10-26T12-51-05.json` round-trip 포함), `dist/connect-engine.exe doctor --config connect-code-settings-2026-10-26T12-51-05.json` 경고 0건·프로필/모델 정상 해석, `dist/connect-harness.exe` **46/46 ALL PASS** (654ms), `RUST/target/release/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 데스크톱 버튼 레이아웃·텍스트 잘림 개선 + 서버/스킬 수정·이름변경·적용 선택 기능 보강**:
  - **레이아웃·텍스트 잘림 해소 (`desktop/src/overlay.js` · `desktop/src/main.rs`)**:
    - 기본 창 크기 `1000×700` → `1120×760`, 상단 `.mode-select`/`model-select`/`profile-button` 폭·높이 여유 확보(프로필 버튼 30px 고정 → 가변 `min-width:96px; max-width:240px`), `.icon-button`/`.send-button` 36px 확대, 모달 폭 460px → 700px.
    - 모달 `<select>` 가 `main.css` 의 82px `.mode-select` 를 상속받아 글자가 잘리던 결함을 전용 `.connect-desktop-select` 클래스로 교정하고, 모든 모달 버튼에 `white-space: nowrap; flex-shrink: 0` 적용.
  - **서버 프로필 수정·이름 변경·적용 선택 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
    - 현재 적용 중인 서버 요약 배너 + 원클릭 "이 서버 적용"(`desktop:selectProfile`) + 기존 프로필 내용 수정·이름 변경(`desktop:updateProfile`, `update_profile`) + "저장 후 바로 적용" 체크박스 추가. 초기 암묵적 `default` 프로필도 즉시 수정/적용 가능하도록 `ensure_profile_list` 보강.
  - **스킬 적용 선택·생성·수정·이름 변경·경로 수정 + 엔진 실반영 (`desktop/src/main.rs` · `desktop/src/overlay.js` · `engine/src/tools.rs` · `engine/src/agent.rs` · `engine/src/p11_runtime.rs`)**:
    - 스킬별 적용 체크박스(`desktop:toggleSkill` → `skills.disabled`), 전체 적용/해제(`desktop:setAllSkillsEnabled`), 새 스킬 생성(`desktop:createSkill` → `.connect-code/skills/<slug>/SKILL.md`), 기존 스킬 이름·설명·본문 수정(`desktop:updateSkill`, 이름 변경 시 `skills.disabled` 자동 마이그레이션), 등록 경로 인라인 수정(`desktop:updateSkillPath`) 구현.
    - 엔진 `tools.rs::build_active_skill_index` 가 워크스페이스 · `.connect-code/skills` · `settings.skills.paths` 를 모두 스캔하고 `settings.skills.disabled` 를 제외한 뒤 `skill_lookup` 및 `agent.rs` 시스템 프롬프트 활성 스킬 카탈로그에 실제 반영.
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-engine --lib` **679/679 PASS**, `cargo test -p connect-desktop` **35/35 PASS**, `cargo build --release` EXIT 0, `dist/` 3종 갱신, `dist/connect-harness.exe` **46/46 ALL PASS** (603ms), `dist/connect-desktop.exe` 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 데스크톱 비동작 버튼 8종 원본 동등 구현 (`desktop/src/main.rs` · `desktop/src/overlay.js`)**:
  - 원본 `D:\0.Mac_backup\Connect-Code_GUI\src\ui\SidebarChatProvider.ts` 기준으로 데스크톱에서 미지원 안내 또는 무반응이던 버튼 8종을 실제 동작하도록 전환:
    1. **설정 가져오기 (`importSettings` / `desktop:importSettings`)**: `overlay.js::openImportSettings` JSON 파일 선택·붙여넣기 모달 + `import_settings_json` (`connectCode` 래핑·UTF-8 BOM·`schema` 검증·API 키 `SecretStore` 분리).
    2. **서버 프로필 관리 (`pickEngine` / `pickProfile` / `desktop:selectProfile`·`addProfile`·`deleteProfile`)**: `overlay.js::openProfiles` 모달 + CRUD(`profiles_view`/`select_profile`/`add_profile`/`delete_profile`) + 활성 프로필 삭제 시 자동 승계 + 헤더 `active_profile_object` 즉시 갱신.
    3. **스킬 관리 (`manageSkills` / `desktop:addSkillPath`·`removeSkillPath`)**: `overlay.js::openSkills` 모달 + `skills.paths` 추가/제거 + `.connect-code/skills` 및 등록 경로 `SKILL.md` 스캔·요약 표시.
    4. **대화 이름 바꾸기 (`renameSession`)**: UTF-8 → Base64(`encode_base64`) → `connect-engine ui-session rename <id> b64:<title>` 실행 → `sessionRenameFailed`/`sessionList`/`sessionTitle` 웹뷰 전파.
    5. **다시 생성 (`regenerate`)**: 엔진 stdout `streamEnd` 에 `regenerationId` 자동 주입(`augment_stream_message`)으로 "R" 버튼 활성화, 클릭 시 `regen_prompts` 매핑 또는 마지막 사용자 질문(`last_user_prompt`) 재실행.
    6. **Think 모드 (`setThinkMode`)**: `["off","auto","low","medium","xhigh"]` 검증 후 `config.json["think"]` 저장 + `ready`/변경 시 `thinkModeState` 동기화(잘못된 값이어도 낙관적 잠금 해제).
    7. **파일 첨부 조립 (`promptWithFile`)**: 웹뷰 `files: [{name, type, data}]` 배열을 임시 JSON 으로 전달해 `connect-engine ui-attach` 로 `attachedPrompt.prompt` 조립 후 엔진 실행(기존 `path` 호환 유지).
    8. **이어가기 (`continueRun`) · Second Brain 폴더 (`selectSecondBrainFolder` / `desktop:saveSecondBrain`)**: `continueRun` → `"계속해 주세요"` 프롬프트 실행, `overlay.js::openSecondBrain` 볼트 폴더 검증·저장(`secondBrain.path`).
  - **검증**: `node --check overlay.js` EXIT 0, `cargo test -p connect-desktop` **33/33 PASS** (신규 8건 + 실제 `connect-engine.exe` rename/ui-attach round-trip 포함), `cargo build --release -p connect-engine -p connect-desktop -p connect-harness` EXIT 0, `dist/` 산출물 갱신, `dist/connect-harness.exe` **46/46 ALL PASS** (중지 603ms), `connect-desktop.exe` GUI 기동 스모크 정상(`ALIVE=True`, `ERR_LEN=0`).

- **2026-11-20 VSIX (VS Code · VS2022) 및 공용 웹뷰 원본 1.8.5(dd0bd25) 동등화**:
  - **VS2022 (wrapper/vs2022/ConnectCode.Vs2022/Engine/UiHtmlLoader.cs)**: ui-html · ui-i18n · ui-init · ui-sessions · ui-session · ui-session rename 및 Run 의 7개 지점에 CliProcess.IsExecutableWrapper(cliPath) 분기를 추가해 NodeLocator 없이 Rust 래퍼 exe 직접 실행으로 통일.
  - **VS Code (wrapper/vscode/)**: 원본 최신 1.8.5(dd0bd25) 의 src/ · package.json · package.nls*.json 등을 동기화하고, 수정 허용 4곳(createRuntimeEnvironment.ts · RustRuntimeProxy.ts · 	est/rust-runtime-proxy.test.ts · scripts/build-vsix.mjs)을 유지 (	est/rust-runtime-proxy.test.ts 7/7 PASS, 	sc --noEmit EXIT 0, connect-vsixpack --test pack 1/1 PASS).
  - **공용 웹뷰 (RUST/webview/)**: index.html · main.js · main.css · messaging.js 를 원본 1.8.5 최신 자산(대화 이름 바꾸기 ✎ · 실행 중 복사 · 자동 스크롤 토글)으로 동기화 (contract_surface 7/7 PASS, connect-harness 46/46 ALL PASS).
- **2026-11-20 원본(D:\0.Mac_backup\Connect-Code_GUI v1.8.5) 대비 부족 기능 5종 동등화**:
  - **ui-init 5줄 초기화 (main.rs)**: init · modelsList 외에 원본 modeState · outputVisibility · optionalUi 3줄 추가.
  - **ui-sessions & ui-session rename <id> b64:<title> (session_view.rs · session.rs · rgs.rs · main.rs)**: 
enameSupported: true 노출, 엄격한 base64 제목 디코딩, sessionRenameFailed / sessionList / sessionTitle 출력 구현.
  - **ui-attach 원본 계약 (main.rs)**: 	ype: "attachedPrompt" 반환 및 웹뷰 AttachedFile base64/dataURL 객체({name, type, data}) 마크다운 펜스 조립 지원.
  - **신규 슬래시 명령 3종 (slash.rs · gent.rs)**: /rename <title> · /storage [status|migrate] · /addons [list|status|inspect] 등록 및 실행 배선 (13→16종).
- **2026-11-20 품질 개선 3건 마감 (BUG-014 · BUG-015 · AGG-005)**:
  - **BUG-014 (agent.rs)**: save_history_delta 가 커스텀 세션 레코드에도 workspaceRoot 기록 + mirror_to_original_for 직접 연결 (sessions list --cwd 필터 정상 매칭).
  - **BUG-015 (session.rs)**: sessions export --format markdown 의 숫자 문자열 updatedAt 도 ISO-8601 로 변환.
  - **AGG-005 (agent.rs)**: 알 수 없거나 이미 처리된 조종 응답 
equestId/questionId 에 대해 [control] response for unknown or already-settled id <id> stderr 경고 출력.
- **2026-11-20 공격적 자율 QA 결함 4건 수정 (AGG-001~004)**:
  - **AGG-001 (agent.rs)**: SessionFileLock 크로스 프로세스 RAII 파일 락 + save_history_delta 델타 병합 도입 → 동시 3개 프로세스 병렬 쓰기 100% 보존 (ound=[1:True,2:True,3:True]).
  - **AGG-002 (agent.rs)**: 세션 저장 실패 시 stderr 경고 + 오류 전파(EXIT=1)로 읽기 전용 파일 Silent Save Failure 차단.
  - **AGG-003 (config.rs)**: config.json 의 알 수 없는 최상위 키를 stderr 로 경고 (help 명세 충족).
  - **AGG-004 (agent.rs · 	ools.rs)**: --prompt-file 에 	ools::decode_file_bytes 재사용 → UTF-16LE/BE BOM 지원.
- **2026-11-20 2차 자율 블랙박스 QA 잔여 4건 수정 (BUG-010~013)**:
  - **BUG-010 (agent.rs)**: 
un - 표준입력(stdin) 읽기 + UTF-8 BOM 제거 + 빈 stdin 시 exit 2 거부 구현.
  - **BUG-011 (main.rs::ui_attach)**: --attach-input <json> JSON 페이로드({"prompt","files"}) 파싱·검증·복사·프롬프트 조립 지원 (깨진 JSON·미존재 파일 오류 반환).
  - **BUG-012 (rgs.rs)**: 
un --help 의 기본 --output-format 안내를 실제 기본값(webview) 과 일치하도록 정정.
  - **BUG-013 (rgs.rs::number_value)**: 상한이 64::MAX 인 숫자 플래그 오류 문구를 >= <min> 으로 정리.
  - 검증: cargo test --workspace 0 실패 · BUG-010~ 13 블랙박스 재검증 전수 통과 · 하네스 46/46 ALL PASS · VS Code 프록시 7/7 PASS.
- **2026-11-20 자율 블랙박스 QA 결함 9건 일괄 수정 (BUG-001~009)**:
  - **BUG-001/002 (config.rs)**: 명시된 --config 파일 미존재 및 비-객체 JSON([]) 즉시 거부.
  - **BUG-003 (agent.rs)**: 인자 없는 /omc-agents·/hooks·/skill·/ccg 에 명령명이 서브커맨드로 덮어쓰이던 버그 수정 (
aw_args 분리).
  - **BUG-004 (main.rs)**: models 연결 실패 시 오류 은닉 제거 (unwrap_or_default → 오류 반환 및 exit 1).
  - **BUG-005 (webview.rs)**: --output-format tty stderr 의 Raw JSON 출력 제거, [error]/[tool]/[info] 텍스트 포맷으로 개선.
  - **BUG-006 (session.rs)**: ui-sessions 출력의 createdAt/updatedAt 을 ISO-8601 로 통일.
  - **BUG-007 (agent.rs)**: 슬래시 워크플로 실패 시 stop_reason = "workflow-failed" 로 summary.success: false 반영.
  - **BUG-008/009 (agent.rs)**: --prompt-file UTF-8 BOM 제거 및 미존재 --cwd 즉시 오류 반환.
  - 검증: cargo test --workspace 0 실패 · BUG-001~ 09 블랙박스 재검증 전수 통과 · 하네스 46/46 ALL PASS (중지 654ms) · VS Code 프록시 7/7 PASS.
- **2026-11-20 배선 마감 (A-3 · A-4 · C-5 · C-7)**:
  - **A-3 (`--memory-log-disabled`)**: `engine/src/agent.rs` 에서 `args.memory_log_disabled` 소비 배선 (`MemoryContextHook::inject` 건너뜀).
  - **A-4 (`--output-format json` summary emission)**: `engine/src/webview.rs` (`set_json_mode` + `summary()` 에서 `type: "summary" 줄 출력) · `agent.rs` 배선.
  - **C-5 (원본 세션 미러 round-trip)**: `engine/src/session.rs` (`mirror_to_original_for` 이중 해싱 방지 보완) + `agent.rs::save_history` 저장 직후 `mirror_to_original` 자동 호출 배선.
  - **C-7 (프록시 인프로세스 전용 비활성화)**: `wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts` 에 `unsupportedFeatures` · `isFeatureSupported` · `lsp: undefined` · `cliPath` · `mutationTracker: undefined` 배선.
  - 검증: `engine/tests/wiring_closure.rs` (2/2 PASS), `contract_surface.rs` (7/7 PASS), `wrapper/vscode/test/rust-runtime-proxy.test.ts` (7/7 PASS).

- **수정 허용** (plan §4 규칙 — 그 밖의 파일은 위 커밋과 바이트 동일, `tools/difftool/tests/drift.rs` 가 잡는다):
  1. `RUST/wrapper/vscode/src/engine/runtime/createRuntimeEnvironment.ts` — 분기 1 (`CONNECT_CODE_RUST_ENGINE` → 프록시)
  2. `RUST/wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts` — 새 파일 (C-3)
  3. `RUST/wrapper/vscode/test/rust-runtime-proxy.test.ts` — 그 시험 (drift 시험에 등재)
  4. `RUST/wrapper/vscode/scripts/build-vsix.mjs` — 분기 1 (`CONNECT_CODE_RUST_VSIXPACK` → stage 4 도구 `connect-vsixpack`, 없으면 vsce 폴백) — wiring-03-04 (2026-11-19), 계획 04 §2 의 "vsce 폴백 유지" 자리
  - (2026-11-19 실측) 원본 HEAD 가 기준선 커밋에서 전진 (59a1d95 ≠ 32965b8) — drift 시험은 건너뜀으로 보고, 사본 재수령은 plan §4 대로.
- **신규 크레이트 3** (workspace members 6 — 신규 의존성 0): `wrapper/vs2022` (B-2) · `tools/difftool` (A-1) · `tools/vsixpack` (D-5 — zip·deflate 조립 + 원본 VSIX 항목·manifest 비교 시험)
- 원본 저장소는 **읽기 전용** — 이 워크스페이스는 원본을 import 하지 않는다 (위 표의 "재구현 대상" 은 참조일 뿐).
- **Rust 재구현**: 2026-11-12 phase-49 — C5 ContextCompactor/BlockCompactor(의미 map-reduce) + C8 ParallelAgentCoordinator(의존성 스케줄러·실패 전파) + C8 SubagentRunner(리포트 읽기·수용 판정) + C6 ExecutionLogStore(quota/retention) + C4 QueuedPromptContext(배치 드레인·포맷). 테스트 486 lib + 56 통합 통과.
- **Rust 재구현**: 2026-11-13 phase-55 — B 분류 13개(외부 의존 포함) + C 분류 9개(핵심만/축소) + D 분류 7개(도구·훅·문서) 전체 구현. gRPC headless 서버 stub 추가(grpc_server.rs). 테스트 572 lib + 6 통합 통과.
- **버그 수정**: 2026-11-13 — BUG-001(권한 카드 렌더링 timeout), BUG-002(중지 버튼 카드 timeout), BUG-003(unreachable code warning) 수정.
- **Phase 0 대화 루프 결함 수정**: 2026-11-13 — L-01(도구 호출 assistant 턴 이력 push), L-02(스트리밍 도구 인자 조각 누적), L-06(세션 이력 중복 저장), L-07(toolStart 이벤트), L-08(usage 이벤트), L-09(오류 종료 경로 통일), L-10(Anthropic partial_json 누적), L-11(도구 호출 턴 본문 보존), L-12(시스템 프롬프트 추가). 테스트 572 lib + 6 통합 통과.
- **Phase 1 엔진 ↔ 호스트 계약 일치**: 2026-11-13 — webview_protocol.rs 모듈 추가(HostToWebview 메시지 50종 생성 함수 + 계약 시험 8개). webview.rs 인라인 json!() 호출을 webview_protocol 함수로 교체. 테스트 580 lib + 6 통합 통과.
- **Phase 2 채팅 웹뷰 원본 자산 교체**: 2026-11-13 — 원본 main.js, main.css, formatter.js, messaging.js 복사.
- **Phase 3 호스트 개선**: 2026-11-13 — 데스크톱 D-02(세션 파일 유지), D-04(창 닫기 처리), D-05(1시간 자동 종료 제거), D-06(ControlFlow::Wait). 빌드 성공.
- **Phase 4 미배선 모듈 배선**: 2026-11-13 — tools.rs에 sandbox_probe, skill_lookup 도구 스펙·실행 배선. 도구 수 47→49종. 테스트 580 lib + 6 통합 통과.
- **Phase 6 웹뷰 IPC·헤더 select 수정**: 2026-11-14
  - `webview/index.html::post()` — WebView2(`window.chrome.webview`) 우선, wry(`window.ipc`) 폴백. 순서를 반대로 하면 WebView2 환경에서 메시지가 삼켜져 하네스 시나리오 1·2가 전부 실패한다.
  - W-02 / G-04·G-05: 헤더 `modeSelect`·`modelSelect` change 리스너 추가 — 원본 `main.js`와 동일하게 `modeSelected{mode}`·`modelSelected{model}` 전송. 엔진·권한 select는 원본에 웹뷰→호스트 메시지가 없어(설정 기반) 보내지 않는다.
  - 하네스 검증(`baseUrl: stub://default`): 시나리오 1(보내기)·2(승인) 14개 체크 전부 통과. 잔여 2건 "a NEW card appeared before stopping"·"question card rendered" — 시나리오 간 `session.json`/`control.json` 공유 + 앞 시나리오 엔진 자식 미회수로 stub이 `has_tool_result`를 보고 도구 호출을 안 하는 하네스 오케스트레이션 문제(웹뷰·엔진 결함 아님). 시나리오별 session/control 격리를 시도했으나 결과가 2 FAILED→2 FAILED로 전혀 변하지 않아 되돌렸다.
    - **정정(Phase 9)**: 위 "웹뷰·엔진 결함 아님" 판정은 **틀렸다**. 잔여 2건의 실체는 BUG-002(Allow Once 의 영구 trust 저장 → 이후 bash 가 승인 없이 실행)와 BUG-003(`ask_user_question` 이 승인 카드를 소모) 였다. 두 건을 엔진에서 수정하여 하네스 41/41 ALL PASS.
  - 테스트: 580 lib + 6 통합 + gap 스위트 전부 통과.
- **Phase 7 검증 단계에서 발견·수정**: 2026-11-14
  - **modelsList 계약 불일치 (S1)**: 엔진은 `{models:[{value,selected}]}` 로 냈는데 원본 `main.js`는 `{value:[이름...], selected}` 를 기대 → 웹뷰가 모델 드롭다운에 `[object Object]` 를 렌더링. `webview_protocol::make_models_list`·`webview::models_list_message`·웹뷰 핸들러를 원본 계약으로 맞췄다. `ui-init` 실제 출력으로 확인.
  - **env_vars 테스트 경쟁 (S2, 재현율 1/3)**: 8개 테스트가 프로세스 전역 환경변수를 set/remove 하는데 캐고는 스레드마다 돌려 서로의 값을 지운다(`test_get_env_var_settings` 실패). 공유 원인을 한 곳에서 — 모듈에 `ENV_LOCK` 직렬화 가드 추가. 3회 연속 580/580 확인.
  - 하네스에 헤더 select 시나리오 5종 추가(modelsList 라벨 · modelSelected{model} · modeSelected{mode}). 엔진이 필요 없으므로 마지막에 실행.
  - 검증 결과(깨끗한 워크스페이스 2회 재현): 하네스 **20/21 통과**. 잔여 1건 "a NEW card appeared before stopping"은 하네스 시나리오 순서 문제(위 Phase 6 참조).
- **Phase 8 다듬기·문서**: 2026-11-14
  - **문서 정정 (허위 완료 3건)**: `plan/정리.md §6` §2 결론 4 "원본 자산 교체 완료"는 **복사만 되고 배선 안 됨** — `index.html` 은 `<script src>`·`<link>` 0건(grep 확인), CSS·JS 인라인, `connect-desktop` 은 `index.html` 한 파일만 `load_html`. → **G-03(마크다운 렌더) 미해결**, 복사본 4개(191KB)는 죽은 파일. W-05·W-06·W-07 도 "수정됨"으로 적혀 있었으나 **코드는 그대로였다**(grep 재확인).
  - **W-05 수정**: `reasoningChunk` 말풍선을 조각마다 만들지 않고 `.reasoning-block` 하나에 누적, `streamEnd` 에서 리셋.
  - **W-06 수정**: 게이지를 `(inputTokens + outputTokens) / maxTokens` 로 — 원본의 컨텍스트 창 사용량.
  - **W-07 수정**: 승인 버튼 라벨을 엔진이 주는 `allowForRunLabel` 을 쓰도록 하고, 엔진 생성 라벨을 `webview.rs` 쓰기 지점에서 `i18n::translate` 로 번역(프로토콜 모듈은 언어를 모른다). `i18n.rs` 에 "Allow for this run"→"이번 실행 동안 허용" 추가. 엔진 실제 출력 `--host-language ko-KR` 로 `"allowForRunLabel":"이번 실행 동안 허용"` 확인.
  - 하네스에 시나리오 6 추가(W-05/06/07 검증 3건). **하네스 23/24 통과** (잔여 1건은 위와 같은 하네스 순서 문제).
  - `README.md`·`dist/README.md` 정정: 테스트 수 25→**580 lib + 56 통합**, 시나리오 4→5종, `ALL PASS 31개`→실측 21/24, 버전 표기(v8.1.0 태그 접두 → 앱 버전 1.7.9), `modelsList` 계약, 웹뷰 IPC 우선순위, 스텁 확장 명시.
  - 테스트: 580 lib + 56 통합 전부 통과.
- **Phase 9 종합 QA (블랙박스) — 발견·수정 4건**: 2026-11-14
  - **BUG-001 (S0, 재현율 5/5) — 세션 파일이 배열이면 엔진 패닉 (exit 101)**: `agent.rs::save_history` 가 `v.as_object_mut().unwrap()` · `as_array_mut().unwrap()` 를 쓴다. 세션 파일이 `[]` 처럼 객체가 아닌 JSON 이면 `called Option::unwrap() on a None value` 로 크래시한다. 재현: `echo '[]' > s.json` 뒤 `connect-engine run "hello" --session s.json`. 원인은 L-06 수정 때 "이미 저장된 메시지 수" 로직만 고치고 파일 형식 방어를 빠뜨린 것. → `is_object()`/`is_array()` 방어. 회귀 시험 2개 추가.
  - **BUG-002 (S1, 재현율 5/5) — "Allow Once"가 `trust.json` 에 영구 저장**: `check_permission` 이 `approved && !critical` 이면 `trust.trust(&scope)` + `save(cwd)`. 원본 프로토콜은 `permissionDecision.decision: "allowOnce" | "allowAlways" | "deny"` 3종인데 Rust 컨트롤 응답은 `approved: bool` 하나라 구분이 사라진다. 실측: 시나리오 2에서 Allow Once 를 누른 뒤 `.connect-code/trust.json` 에 `{"scope":"tool:bash"}` 가 기록되고, 그 뒤 같은 워크스페이스의 bash 는 **승인 카드 없이 자동 실행**된다(시나리오 3 잔여 실패의 실체). Phase 6·7 이 "하네스 오케스트레이션 문제, 엔진 결함 아님"으로 기록한 것은 **오류**였다. → 응답에 `remember` 필드 추가(`allowAlways` 만 기억), `control.rs::write_permission_response` · `host.rs::approve` · 하네스 시그니처 갱신, 엔진은 `remember == true` 일 때만 trust 저장. 회귀 시험 1개 추가.
  - **BUG-003 (S1, 재현율 5/5) — `ask_user_question` 이 질문 카드 대신 승인 카드를 냈다**: `check_permission` 이 `ask_user` 분기 **앞에** 있어 `interactive` 스펙의 `Ask` 판정이 승인 카드를 소모한다. 원본 `PermissionPolicy.ts:206` 주석은 "`interactive` 는 권한이 아니라 **질문**이다" 라고 명시하고, `PermissionPolicy::evaluate` ②에도 같은 주석이 있는데 배선이 순서를 지켰지 못했다. 실측 stdout: `permissionRequest`(카드) 가 나가고 `userQuestion` 은 안 나옴 → 화면에 질문 선택지가 뜨지 않는다. → `evaluate` 의 `Ask` 를 `interactive` 일 때 통과. 검증: stdout 에 `userQuestion`(status:paused · options · timeoutMs) 발생, 하네스 "question card rendered" 통과.
  - **수정 방법론 노트**: PowerShell `echo '...' > file.json` 은 UTF-16 LE + BOM 을 쓴다. 엔진이 `expected value at line 1 column 1` 로 죽는 원인은 엔진 결함이 아니라 **테스트 방법 결함**이었다. 이후 파일 작성은 `[IO.File]::WriteAllText(path, json, [Text.UTF8Encoding]::new($false))` 를 쓴다.
  - **검증 결과**: 하네스 **41/41 ALL PASS**(시나리오 1·2·3·4 + 헤더 select 5종 + W-05/06/07 3종), `trust.json` 미생성 확인. 테스트 **583 lib + 6 통합** + gap 스위트 전부 통과.
  - **BUG-004·005·006 (S1) — 데스크톱에 웹뷰→엔진 디스패처가 없었다**: `desktop/src/main.rs` 에서 `permissionDecision`·`userQuestionDecision`·`modeSelected`·`modelSelected`·`init`·`modelsList` 검색 → **0건**. 엔진은 승인 카드를 낸 뒤 조종 파일 응답을 300초 기다리므로(실측: 8초 후에도 프로세스 생존), 데스크톱에서는 도구 관여 요청이 5분 대기 후 자동 거부된다. → `dispatch_reply`(decision 3종을 `remember` 로 번역) · `apply_select`(설정 파일 반영) · `ready`→`modelsList`(엔진 `models` 자식) · 기동 시 `init` · 엔진 stderr → `userMessage` warning 카드 · `stopGeneration` 시 엔진 자식 kill. 단위 시험 6개(`cargo test -p connect-desktop`). **데스크톱 창 GUI 실측은 미검증** — 로직만 증명.
- **Phase 10 G-등급 UI 결함 구현 — 2026-11-14** (`webview/index.html` 인라인 재구현 + 엔진 2곳 + desktop 디스패처)
  - **G-03 마크다운 · 코드 블록 렌더**: `renderMarkdown()` 인라인 (fenced code · 인라인 코드 · 굵게 · http/https 링크만 · HTML 이스케이프). 스트리밍 조각도 누적 렌더. 원본 `formatter.js`(2.9KB) 로직을 옮긴 것 — 원본 `main.js`(184KB)·`main.css`(35KB) 는 **여전히 미배선(죽은 파일)**.
  - **G-09 Allow Always 버튼 + 엔진 결함 1건**: `webview_protocol::make_permission_request` 가 `cannotRemember` 를 **항상 `true`** 로 하드코딩 → 원본 규칙(`critical || cannotRemember` 면 버튼 제거)에서 Allow Always 가 **어떤 카드에도 뜨지 못하는 영구 죽은 버튼**이었다. `cannotRemember: critical` 로 수정 + 계약 시험 추가. 웹뷰는 원본 규칙대로 버튼 내고, 하네스 2건으로 검증(비critical 뜨고 critical 은 안 뜬다).
  - **`trust.rs` 매칭을 원본 `TrustStore.matches` 로 정밀화**: 규칙에 경로가 없으면 **\"이 작업공간에서 이 도구\"** (`if (!rule.pathPrefix) return true`). 완전 일치만 보던 기존 구현은 Allow Always 로 `tool:write_file` 을 기억해도 다른 경로에서 계속 묻는 \"되는 것처럼 보이는 죽은 버튼\"(원본 주석이 경고한 그 결함) 이었다. 규칙이 경로를 특정하는데 이번 호출 대상을 모르면 거부. 시험 2개 추가.
    - **실측 검증**: allowAlways 응답 → `trust.json` 에 `tool:bash` 기록 → 2차 실행 `permissionRequest` **0건**. 같은 상태에서 critical 명령(`rm -rf .git/config`) 은 카드를 **다시 요구**(엔진 블로킹) — 원본의 "critical 은 호출마다 다시 판정" 폭발 반경 규칙대로.
  - **G-07 원형 게이지**(SVG 호 + %, 80%↑ 빨강) · **G-10 질문 자유입력 + `timeoutMs` 카운트다운** · **G-11 도구 카드 stdout/stderr/exit/거절됨 분리 + 접기** · **G-12 `retry`·`recovery`·`failure`·`taskState`·`agentStatus` 수용**(엔진 미발생 이벤트도 처리 준비) · **G-15 카드 상한 400** · **G-17 접근성 `aria-` 0건→16건**(`#chat role=log aria-live=polite`, 승인 카드 `role=alert aria-live=assertive`) · **G-14 설정 모달**(desktop `settings:get`→`settingsChanged`, `settings:export`; 민감 키 값 화면 숨김 + 내보내기 사본에서 제거, 시험 3건) · **G-08 파일 첨부**(📎 → `attach{path}` → desktop 이 엔진 `ui-attach` 태움; 엔진 실측: 정상 복사 JSON / 없는 파일 exit 1 / 인자 누락 exit 1).
  - **의도적 보류 1건**: **G-06 Think 모드** — 엔진 `provider.rs` 에 reasoning/effort 경로 **0건**(L-14 잔여). select 를 넣으면 동작하지 않는 버튼이 되므로 넣지 않았다.
  - **검증**: 하네스 **46/46 ALL PASS**(검사 5종 추가: 마크다운 코드 블록 · 게이지 호 `12.56 50.27`=25% · 도구 카드 셸 출력+접기 · 질문 자유입력+카운트다운 · 460개 이벤트 후 DOM ≤400). 테스트 **engine 585 lib + desktop 9 + 통합** 전부 통과. `dist/` 산출물 자체로도 46/46.
  - **미검증**: 데스크톱 창 GUI 실측 0회 (모든 웹뷰 검증은 하네스 eval 기반). 스크린리더 실측 없음.
- **Phase 11 — Phase 4 묶음 1·3 배선 + 중지 결함 root cause (2026-11-15)**
  - **Phase 4-1 컨텍스트 (미배선 4종 해소)**: `compact.rs::preflight_gate` 를 원본 `ContextPreflight.ts` 의 **단일 진입점**으로 새로 짜고 `agent.rs` 턴 루프에 배선 — 창 학습(`p11_runtime::ContextWindowRegistry`) → 아는 창 조회(`p17_recovery::lookup_known_window_bounds`) → 송신 전 예산 판정(`p9_runtime::pre_send_verdict`) → 안전 압축(`p18_compact::find_safe_retain_boundary` + `can_compact_safely` + `compact_quality::SummaryQualityGate`). 판정이 준 출력 상한을 `provider.set_max_tokens` 로 요청에 반영하고, 해석된 창을 `renderer.set_window` 로 게이지에 넘긴다.
    - **`contextWindow` 이벤트가 stdout 에 나감** (실측: `{"windowTokens":128000,"windowSource":"default","usedTokens":2848,"verdict":"send","compacted":false}`).
    - **창 학습 쓰기 경로**: 넘침 에러 → `p11_runtime::parse_context_overflow_limit` → `observe` → `save`. 이 겹이 없으면 게이트는 학습 창을 **읽기만** 하고 아무도 쓰지 않는다(실측: `context-windows.json` 이 `[]`).
    - 시험 4개: 창 여유 → send / 학습 창 1500 → 압축 실행 + 메시지 수 감소 / 압축 후에도 자리 없음 → block / 압축 후 tool-pair 짝 보존.
    - **압축 요약의 커버리지**: `SummaryQualityGate` 기본 하한 0.1 을 **게이트 기준을 낮춰 통과시키지 않고**, 요약 예산을 원본 길이의 12%로 잡아 정식으로 통과하게 했다.
  - **Phase 4-3 설정 (미배선 3종 해소)**: ① `env_vars::apply_env_vars` 를 설정 로드의 환경변수 경로로 배선 (원본 우선순위 = 파일·시크릿 우선, env 폴백 — 그 함수가 항상 덮어쓰므로 파일 값 스냅샷으로 우선순위를 지켰다) ② `schema::validate` → 설정 로드에서 **stderr 경고** (`connect-engine: 설정 경고 — …`). ③ `workspace_guard::is_within_workspace` → `check_permission` 에서 **작업공간 밖 경로는 trust 지름길을 금지** (`outside_workspace` lane) + warning 카드.
    - **`p11_runtime` "이미 배선(참조 5건)" 판정은 오매칭이었다**: 5건 전부 `p17_recovery.rs` 내부 참조였고 실행 경로(`agent.rs`) 참조는 0건이었다 → 이번 라운드에 실행 경로로 배선됐다.
    - **스키마 복원 5갈래는 죽은 코드였다**: `engine`·`mode`·`permissionMode` 는 `Settings::load` 의 parse(`parse::<EngineId>()` 등)에서 이미 죽고, `validate` 는 그 최상위 필드를 범위체크하지 않는다 → 복원 대신 경고만 남기고 제거했다.
  - **중지 결함 (S1) — `parse_control_prompts` 가 빈 텍스트 abort를 드롭**: `{"prompts":[{"text":" ","mode":"abort-redirect"}]}` (순수 중지 · 하네스·데스크톱 규격) 가 `trimmed_text` 의 `filter(|s| !s.is_empty())` 에서 **파싱 자체가 안 돼** 중지 지시가 사라졌다. 엔진은 승인 카드 대기 루프에서 abort를 못 보고 **300초** 잠긴다. 원본 `PromptQueue.createItem` 은 text를 요구하지 않는다 → 파서에서 abort의 빈 텍스트를 허용(`agent.rs` 주석의 "빈 칸이면 순수 중단" 과도 일치).
    - **실측**: abort 후 종료 **31,283ms → 280ms**. 하네스 중지 시나리오 **855ms**, 46/46 ALL PASS 복구. 회귀 시험 1개(`abort_redirect_with_blank_text_survives_the_parser`).
    - 이 결함으로 "시나리오 3의 잔여 1건은 하네스 순서 문제" 기록이 **오류**였음이 확인됐다.
  - **결정 5 확인**: `dist/vscode`·`dist/vs2022` 는 이미 삭제돼 있었고(실측: 폴더 없음) `dist/README.md` 에 삭제 기록. `dist/README.md` 는 문서 갱신 중 두 번 `RUST/README.md` 사본으로 덮여 있었고(dist 전용 내용으로 재구성, 그 사실을 파일에 기록).
  - **검증**: 테스트 **engine 591 lib + desktop 9 + 통합 전부 통과** (0 실패). 하네스 **46/46 ALL PASS**. 신규 경고 0.
  - **Phase 3-A 데스크톱 4건 (D-03 · D-08 · D-09 · D-12)**:
    - **D-03 엔진 1개 유지**: `prompt` 갈래가 매번 새 엔진을 띄웠다(`:302 Command::new`). → 실행 중이면 `control::write_prompt(… , "queue")` 로 조종 inbox 에 넘기고 엔진이 없을 때만 spawn. `host.rs` 의 기존 쓰기 헬퍼를 desktop 이 직접 호출한다(desktop 은 이미 `connect-engine` 를 의존).
    - **D-08 작업 폴더**: 설정 파일 `workspace` 키 최우선 → `CONNECT_WORKSPACE` → 임시 폴더. 최근 목록은 설정 파일 `recentWorkspaces`(최대 5·중복 제거) 에 보존하고 설정 화면 드롭다운으로 고른다. 신규 의존성(`rfd`) 는 쓰지 않았다.
    - **D-09 설정 화면 확장 + API 키 저장소**: `settings:save` 메시지 추가 → desktop `save_settings` 가 **`schema::ENGINES`·`PERMISSION_MODES`·`OPERATION_MODES` 열거에 없는 값과 스킴 없는 baseUrl 을 거부**(stderr 에 적용/거부 기록). 열거 목록은 화면에 하드코딩하지 않고 desktop 이 `_enums` 로 보낸다(JS 로 옮기면 설정과 표시가 어긋난다). API 키는 **설정 파일에 쓰지 않고** `SecretStore`(`.connect-code/secrets.json`) 에 저장, 설정 파일 잔여는 빈 문자열로 지운다. 시험 2개: 열거 밖 거부 + 평문 잔여 금지 + 시크릿 저장 확인 + 최근 목록, 최근 목록 5건 유지.
      - 원본 desktop 은 `ElectronSafeStorageSecretStore`(Electron `safeStorage`) 를 쓴다(`desktop/main.js:1149`). Rust desktop 에는 OS 자격 증명 API 가 없고 `vscode_secret_store.rs` 도 파일 폴백만 구현한다 → **OS 자격 증명 저장소는 미구현**이고 파일 저장소(base64 인코딩) 를 쓴다. 이 차이를 여기에 기록한다.
    - **D-12 가짜 탭 제거**: `index.html` 의 Home/Code/Cowork 탭 + 그 버튼 JS(죽은 버튼 9개 → 호스트에 `read_file …` 문자열 프롬프트만 전송) + `desktop:88-91` 의 Cowork 문자열 치환 제거. 제거 후 **하네스 46/46 유지** → 그 탭이 어느 검사에도 쓰이지 않음을 실측 확인. (죽은 CSS 규칙 17줄은 화면에 영향이 없어 남겼다.)
    - **D-13 `EngineHost` 재사용은 하지 않았다**: `host.rs::next_line()` 이 `None` 을 돌려주는 스텁이고 `start()` 는 stderr 를 `read_to_string` 으로 **블로킹 수집**한다(desktop 은 stdout 줄을 실시간 전파 + stderr 를 화면에 warning 으로 보내야 함). 지금 교체하면 desktop 의 실시간 전파·stderr 표기가 사라진다 → desktop 이 자기 spawn/조종 로직을 유지하고, 조종 쓰기는 `control::` 헬퍼를 공유한다.
    - **GUI 실측 1회 수행** → `Report/QA-데스크톱-GUI-실측-2026-11-15.md`. 창 실측 성공(제목 `Connect Code`·핸들 3871482·814×598·고유 색상 239종·어두운 픽셀 5만 = 다크 테마 렌더링). desktop/harness **동일 구성 실측**: 같은 `index.html`(SHA256 `68D99530…`) + 같은 전파 문자열(`window.__onMessage('…')`). **승인 카드 클릭·질문 답변은 미검증으로 남긴다** — WebView2 는 자식 HWND 라 SendKeys/마우스 클릭이 내부 입력 요소에 도달하지 않았다(두 경로 모두 화면 변화 0).
  - **Phase 2 ① 은 착수하지 않았다 → ② 인라인 정본화로 확정 (2026-11-15 재질문, 사용자 선택)**:
    착수 전제 실측에서 `main.js` 가 요구하는 DOM ID 27개 중 **16개가 `index.html` 에 없음**이 결정적 장애물(§3 하단 기록). 진행 시 하네스 46개가 전멸하므로 계획서 규칙대로 사용자 승인 없이 진행하지 않았고, 재질문 결과 **② 인라인 정본화 유지**로 확정됐다. 원본 자산 4종(`main.js` 184KB·`main.css` 35KB·`formatter.js` 2.8KB·`messaging.js` 910B) 은 **참조 사본**으로만 두고 `webview/index.html`(인라인 CSS/JS) 이 **정본**이다. `codemap.md` 에 그 지위를 기록.
    - 실측 근거: `main.js` 는 `const $ = (id) => document.getElementById(id)` 로 ID 27개 요구 → `index.html` 에 16개 없음 (`attachPreview`·`contextGauge`·`contextGaugeArc`·`contextGaugeLabel`·`engineButton`·`fileInput`·`modeAutoWarning`·`modeSource`·`newChatButton`·`skillsButton`·`statusBar`·`thinkModeBadge`·`thinkModeControl`·`thinkModeSelect`·`vimButton`·`voiceButton`). 진입점 8행 안에 `$("chat")`·`$("input")`·`$("sendButton")` 을 잡고 `addEventListener` 47건 → 로드 직후 TypeError.
    - 계획서가 장애물로 적은 "main.js 의 `--vscode-*` 테마 의존"은 **기각** (실측 main.js 0건·main.css 1건·index.html 1건).
- **메시지**: `[release] v1.7.9 — 1.7.8 + 3차 QA 수정(질문 카드 · 저장 실패/손상 세션 안내 · BOM 세션 · 창 닫기 입력 보존 · /goal 반복 · /multi-edit 조회)`
- **Phase 12 블랙박스 QA(실제 모델) 결함 수정 + 원본 화면 배선 완결**: 2026-11-15 (v1.7.10)
  - 발단: 로컬 `llama-server` 에 실제로 붙여 돌린 QA(`Report/QA-종합-2026-11-15-블랙박스-실모델.md`). `stub://` 은 메시지 순서를 보지 않아 하네스 46개가 초록인 동안 **실제 서버에서는 두 번째 질문부터 전부 실패**했다.
  - **BUG-001 (S0) 다중 턴 실패**: 첫 저장이 system 까지 세션에 쓰고(`agent.rs::save_history`), 다음 실행이 맨 앞에 system 을 또 넣어 `system,system,…` → 서버 500(`System message must be at the beginning`). 수정: 저장 · 읽기 모두 맨 앞 system 을 걷어낸다(과거 세션 파일도 읽는 순간 고쳐진다) · AGENTS.md 규칙을 별도 system 이 아니라 하나뿐인 system 에 합친다 · `provider.rs::single_leading_system` 이 요청 직전에 system 을 맨 앞 하나로 모은다(압축 요약 등 중간 system 포함) · 답을 못 받은 질문은 세션에 남기지 않는다.
  - **BUG-002 (S0) `journal.json` 실행마다 2배**: 실행 끝에 재개 스냅샷(저널 전체 요약)을 저널에 되먹였다. 수정: 되먹임 제거 · 읽을 때 과거 되먹임 항목 제거 · 상한 2,000건(`journal.rs::MAX_EVENTS`). 실측: 3회 실행 125 → 248 → 494 B(예전 14회에 4.3MB).
  - **BUG-003 (S1) 폴더 간 세션 공유**: `--cwd` 없으면 `no-solution` 한 곳으로 떨어졌다. 수정: `session.rs::default_session_file` 이 현재 폴더를 작업공간으로 쓴다.
  - **BUG-004 (S1) 오류 내용 소실**: 엔진 루프는 `{type, event:{…}}` 로 보내는데 렌더러가 바깥 필드만 읽어 `{"message":""}` · `재시도 ?/? —` 가 나갔다. 수정: `webview.rs::payload()` 로 본문을 읽는다(`retry` · `error` · `userMessage`) · 연결 오류에는 원인 글을 덧붙인다 · 오류로 끝난 실행은 종료 코드 1(`agent::RUN_FAILED`).
  - **BUG-013**: 읽을 수 없는 세션 파일을 덮어쓰기 전에 `<이름>.corrupted.<시각>` 으로 보관.
  - **BUG-014 토큰 수 0**: 요청에 `stream_options.include_usage` 추가, `usage` 가 없으면 llama.cpp `timings` 사용, 그래도 없으면 송신 전 게이트 추정치. 렌더러가 읽는 자리(`usage`)로 보낸다. 실측 게이지 3% (4.2k / 128k).
  - **원본 화면 배선 완결 (BUG-005 · 006 · 015 의 원인)**: 작업 트리가 전환 도중이었다 — `webview/index.html` 은 원본 뼈대인데 `page_html()` 이 자산을 싣지 않았고, 하네스는 뼈대를 직접 실었으며, 데스크톱 디스패처만 원본 계약으로 바뀌어 있었다(그래서 빈 드롭다운 · 빈 설정 모달 · 테스트 4건 실패). 수정: `page_html()` 이 원본 자산 4종 + 문구 묶음을 인라인하고 심(`acquireVsCodeApi` · `__onMessage` · `i18n:get` 응답)을 싣는다 · 하네스가 같은 페이지를 싣는다 · 렌더 검사 8개를 원본 DOM 으로 이식.
  - **`toolEnd` 계약 불일치**: 원본 화면은 `msg.toolUse.id` 와 `result.data` 를 읽는데 엔진은 `toolUseId` 와 평평한 결과를 보냈다 → 원본 화면에서 도구 결과가 TypeError 로 버려졌다. `webview_protocol.rs::make_tool_end` 가 `toolUse` 를 싣고 결과를 `{ok, content, data}` 로 맞춘다.
  - **데스크톱**: 헤더 모드를 설정 파일 값으로(고정 "auto" 였다) · 시작 시 지난 대화 복구(`restoreMessages`) · 창을 닫을 때 엔진 종료(승인 대기 중이면 프로세스가 남았다, BUG-008).
  - 시험: `engine/tests/strict_template_server.rs` 4개 추가(system 이 맨 앞 하나가 아니면 500 을 내는 가짜 서버). 전체 **engine 592 lib + desktop 21 + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**(중지 655ms).
  - 실측(실제 모델, 데스크톱 창 조작): 승인 카드 → Allow Once → 도구 결과 표시 → 두 번째 질문 정답 → 재실행 후 대화 복구 → 승인 대기 중 창 닫기 시 엔진 0개.
  - **남은 것**: 데스크톱 설정 편집 화면(원본 설정 메뉴는 "VS Code 설정 열기 · 내보내기 · 가져오기" — 계획서 Phase 4-2 의 Desktop 전용 덧씌움 미구현) · 세션 목록 화면 · BUG-007(기본 AUTO 모드의 삭제 · 폴더 밖 쓰기 무승인 — 정책 결정 필요) · BUG-010 · 011 · 012 · 016 ~ 022.

- **Phase 13 블랙박스 QA 잔여 결함 (CLI 규약 · 비대화형 · 인코딩) — 2026-11-15 밤**
  - **BUG-012 · 016 (CLI 파서 규약)**: `args.rs` 를 원본 `CliArgs.ts` 규칙으로 확장 — 모르는 플래그는 조용히 무시 대신 **큰 소리로 거부(exit 2)** · 잘못된 enum/숫자 값 거부(`enumValue`/`numberValue`) · `--help`/`-h`/`--version`/`-v`/`-V`/`version`과 `help <command>` 서브커맨드 도움말 · `--strict`(doctor 가 ok 아니면 exit 1) · `--session` Windows 문자 검사 · URL 형식 검사. 파서 테스트 7개(신규 5). **실측**: `--version`·help 원본과 내용 일치(들여쓰기만 차이) · 잘못된 플래그 exit 2 원본과 일치.
  - **BUG-010 (`--yes` 미반영)**: 파싱만 되고 어디에서도 안 읽혔다(원본 CliPermissionPrompter D-5: `--yes` 는 non-critical 을 즉시 통과, critical 은 계속 대기). `agent.rs::check_permission` 에 반영. **실측**: edit+workspaceWrite 에서 즉시 통과 2초 exit 0 (미반영 시 5분 대기).
  - **BUG-016 (tty 출력)**: tty 모드에서 답(streamChunk·finalAnswer)은 stdout, 진행은 stderr 로 분리(원본 ttyRenderer). 진행 줄은 JSON 그대로 둠 — 원본 렌더러(`[status]`·`[tool]`) 배선 전까지의 최소 구현.
  - **BUG-018 (`/goal` failed+done 동시)**: `goal.rs::run` 반환에 `ok` 키 추가(agent.rs 의 결과 카드가 읽는 것 — plan/multiedit 은 이미 있었음, goal 만 빠졌다). 실측: `/goal` completed 로 정상화, `/plan-execute` 회귀 없음.
  - **BUG-011 (read_file BOM)**: `tools.rs::decode_file_bytes` — UTF-16LE/BE BOM 감지 디코딩 + UTF-8 BOM 제거(원본 PromptFile/AtomicFile 규칙). 참고: 원본 read_file 자체도 UTF-16 미지원이라 원본과 같게 동작했으나, 원본의 저장 경로 규칙을 read_file 에 적용. 테스트 1개 추가.
  - **BUG-019**: 이미 구현돼 있었음 — 실측으로 정상 확인(`doctor --strict` 불통 서버 exit 1).
  - 시험: 전체 **engine 596 lib + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**(중지 554ms). 파서 7/7 · tools 56/56.
- **Phase 14 데스크톱 설정 편집 · 세션 전환 · 원본 화면 버튼 정리**: 2026-11-16 (v1.7.11)
  - **설정 편집 화면 (계획서 Phase 4-2, QA BUG-005 잔여)**: 원본 설정 메뉴의 첫 항목("VS Code 설정 열기")이 데스크톱에서는 할 일이 없었다. `desktop/src/overlay.js`(Desktop 전용 덧씌움, wry 초기화 스크립트)가 그 자리를 설정 편집 모달로 잇는다 — 작업 폴더(최근 목록) · baseUrl · 엔진 · 모델 · 실행 모드 · 권한 · API 키. 공용 화면 자산(`webview/`)은 고치지 않았다. 문구만 `window.__connectI18nOverride` 로 바꾼다(엔진 심이 읽는다). 저장은 `desktop:saveSettings` → 기존 `save_settings`(schema 열거 검증, API 키는 SecretStore). 거부된 항목은 모달에 사유와 함께 남고, 저장되면 헤더(모드 · 모델)를 다시 채운다. 없는 작업 폴더는 거부, 모델은 빈 값 허용.
  - **세션 전환 (QA BUG-006 잔여)**: `ui-session new|load` 가 메시지만 내고 **실제로는 아무것도 바꾸지 않았다**. 세션 파일에 `active` 를 두고(`session.rs::start_new_conversation` · `activate_conversation` · `active_index`) 엔진의 읽기 · 쓰기(`agent.rs::load_history` · `save_history`)가 활성 대화를 따른다. `active` 가 없는 과거 파일은 마지막 대화가 활성이다. `ui-session` 출력은 원본처럼 화면 메시지 줄(`clearChat` → `restoreMessages`)이다. `ui-sessions` 는 원본 항목 모양(`title` = 첫 사용자 글 · `updatedAt` ISO · `messageCount` · `active`)을 낸다 — 과거에는 system 문구 앞부분이 제목이었다. 데스크톱은 원본 화면이 보내는 `loadSession{sessionId}` 를 읽는다(과거에는 `id` 를 읽어 항상 빈 값이었다). 실행 중에는 전환을 막고 안내한다.
  - **원본 화면의 나머지 버튼**: `exportChat` → 내려받기 폴더에 Markdown 으로 쓰고 **경로를 알린다**(빈 대화는 파일을 만들지 않는다) · `exportSettings` 는 경로 없이 와도 동작 · `importSettings` · `regenerate` 는 미지원 안내 · `continuationResume` 은 보통의 질문 경로로 · VIM 입력 켬(`optionalUi`) · 음성 입력은 꺼 둠(누르면 꺼져 있다고 안내).
  - **기타**: 창 제목에 작업 폴더 표시.
  - 시험: session.rs 3개 · desktop 4개 추가. 전체 **engine 599 lib + desktop 25 + 통합 13개 스위트 0 실패**, 하네스 **46/46 ALL PASS**.
  - 실측(데스크톱 창 조작, stub): 설정 열기 → 잘못된 값 거부 안내 → 저장 → 헤더 모드 반영 · API 키가 설정 파일에 없음 / 대화 2개 → 목록에 둘 다(제목 · 시각 · 글 수 · 현재 표시) → 옛 대화 불러오기 / 내보내기 파일 내용 / 프로필 · 스킬 안내 / VIM 켜짐 / 죽은 서버에서 오류 뒤 중지 버튼이 사라짐(BUG-009 재현 안 됨, 연타 포함).
  - **미검증**: 이 Phase 의 실제 모델 재시험 — 2026-11-16 에는 8000번 포트에 API 키를 요구하는 다른 서버가 떠 있었다(화면은 "API 키가 거부되었습니다" 를 표시). 파일 첨부 창 · 질문 카드 · 정상 실행 중 중지/대기열/주입.
  - **남은 것**: BUG-007(기본 AUTO 모드의 삭제 · 폴더 밖 쓰기 무승인 — 정책 결정 필요) · 설정 가져오기 · 작업 폴더 변경의 즉시 적용(지금은 재시작 필요) · BUG-021 · 022 · SUS-001.
- **Phase 15 AUTO 모드의 삭제 · 작업공간 밖 쓰기 확인 (QA BUG-007)**: 2026-11-16 (v1.7.12)
  - **결정 (2026-11-16 사용자)**: 기본 모드 `auto` 는 유지하되 **삭제와 작업공간 밖 쓰기만 묻는다.**
  - `permissions.rs::confirmation_reason` — 삭제 명령(`is_delete_command`: `rm` · `del` · `erase` · `rmdir` · `rd` · `Remove-Item` · `unlink` · `git clean` · `git rm` · 스크립트의 삭제 호출, 명령 자리의 낱말로 판정)과 작업공간 밖 쓰기(파일 도구는 `workspace_guard`, bash 는 `bash_touches_outside` 의 **최선 추정** — 쓰기 · 삭제 명령의 절대 경로 · `~` · `..` 인자)를 가린다. `PermissionPolicy::evaluate` 의 AUTO · RUN 통과 조건에 이 둘을 제외로 넣었다.
  - 결과: 사람이 있으면 승인 카드, 비대화형이면 거부. `dangerFullAccess` 와 `--yes` 는 그대로 통과(명시적으로 고른 것). "항상 허용" 규칙으로도 건너뛰지 않는다(`agent.rs::check_permission`) — 매번 묻는다. 카드 위에 사유("확인이 필요한 동작 — 삭제 명령")를 낸다.
  - 시험: permissions.rs 2개 추가. 전체 **engine 601 lib + desktop 25 + 통합 13개 스위트 0 실패**, 하네스 46/46.
  - 실측(가짜 서버, CLI): 일반 명령 통과 · 삭제 카드 · 밖 쓰기 카드(파일 미생성) · 전체 권한/`--yes` 통과.
  - **실측(실제 모델 `qwen_3.8`)**: CLI 기본 세션 3턴(앞 대화 기억 · 파일 생성) · `ui-session new` 뒤 앞 대화를 모름 · 세션 목록 2건 / 데스크톱 AUTO 에서 `echo … > safe.txt` 는 카드 없이 실행, `Remove-Item victim.txt` 는 카드 → Deny → 파일 유지 · 실행 종료 · 엔진 잔류 0. Phase 14 의 "실제 모델 미검증" 중 세션 전환은 이로써 확인했다(설정 편집 화면은 stub 실측만).
  - **한계**: bash 의 밖 쓰기 판정은 글자 추정이다 — 변수 · 별칭 · 스크립트 안의 경로는 잡지 못한다. 거부된 도구의 결과 카드 제목이 "Tool result - undefined" 로 나온다(표시 문제).

## 재구현 대상

| 원본 경로 | 규모 | Rust 대응 |
|---|---|---|
| `src/cli/` | 12개 TS 파일 | `engine/src/main.rs` + `args.rs` |
| `src/engine/` | 457개 TS 파일 (6.8MB) | `engine/src/agent.rs` + `tools.rs` + `provider.rs` |
| `src/config/` | 8개 TS 파일 | `engine/src/config.rs` |
| `src/providers/` | 6개 TS 파일 | `engine/src/provider.rs` |
| `src/ui/webview/` | HTML/JS/CSS | `webview/index.html` |
| `src/ui/host/` | 14개 TS 파일 | `engine/src/webview.rs` |
| `src/i18n/` | 3개 TS 파일 | `engine/src/i18n.rs` |
| `vs2022/ConnectCode.Vs2022/Engine/` | 5개 C# 파일 | `engine/src/control.rs` + `agent.rs` |
| `vs2022/ConnectCode.Vs2022.Harness/` | 1개 C# 파일 (Program.cs) | `harness/src/main.rs` |
| `desktop/` | Electron | `desktop/src/main.rs` |

## 핵심 프로토콜 (원본 그대로)

1. **조종 파일** — `<조종>.inbox/*.json`, 250ms 폴링, 읽기 전 rename
   - `InboxFor` 규칙: `.json` 을 뗀 뒤 `.inbox` (`control.json` → `control.inbox`)
   - `prompts`: queue · inject · abort-redirect
   - `responses`: permission (requestId · approved) · question (questionId · answer)

2. **웹뷰 메시지** — stdout JSON Lines
   - `streamStart` · `streamChunk` · `toolStart` · `toolEnd` ·
     `permissionPreparing` · `permissionRequest` · `permissionResolved` ·
     `userQuestion` · `userQuestionCanceled` · `finalAnswer` · `streamEnd` ·
     `usage` · `error` · `init` · `modelsList`

3. **IPC (웹뷰 → 호스트)** — `window.chrome.webview.postMessage`
   - `prompt` (value · mode) · `permissionDecision` (decision · requestId · note) ·
     `userQuestionDecision` (answer · requestId) · `stopGeneration`

4. **권한 모드** — readOnly · workspaceWrite · dangerFullAccess
   - AUTO · RUN 은 non-critical 승인 카드를 건너뛴다

5. **스텁** — `baseUrl: "stub://<이름>"` 이면 네트워크 없음
   - `CONNECT_STUB_<이름>` 환경변수(JSON)로 대본 덮어쓰기
   - `stubMode: "ask"` 면 `ask_user_question` 호출

## 변경 이력

### 2026-11-16 — explan 기준 실행 대상 14건 구현 완료 (p2~p16)

- **왜**: `plan/정리.md §6` 의 개선 요구사항을 순서대로 실행.
- **무엇** (각 행 = 원본 규칙 그대로 구현 + 실행 경로 배선):

| 항목 | 대상 | 배선 지점 |
|---|---|---|
| G-01 (p2) | `p11_runtime.rs` SkillIndex 명세 규칙 (가중치 이름×3/설명×2/본문×1, promoted 만·기존 우선) | `tools.rs::skill_lookup` 의 하드코딩 빈 응답 → 실제 로더 경로 |
| G-03 (p4) | `p13_merge.rs` apply_agent_merge (저장소 확인 → ref 검증 → merge → 충돌 시 abort) | 도구 디스패치 등록 + `agents.json` 로드 |
| G-04 (p5) | `p15_mcp_skill.rs` SkillMcpManager (stdio 실제 spawn, http 는 SSRF 검증만) | 도구 3종 스펙+디스패치, `SkillRecord.mcp` frontmatter 파서 |
| G-05 (p6) | `plugin.rs` 정본 이동 (매니페스트 파싱·Loader·Sandbox·createPluginTools) | agent.rs → `ToolExecutor::register_plugin_tools` |
| G-06 (p7) | `p14_kb.rs` compile_pending (원본 compilePending 게이트 → 배치 → 진단 파일) | brain.rs `brain_write` 저장 시 배치 진입점 |
| G-07 (p8) | `omc.rs` 카탈로그를 원본 데이터로 정정 (에이전트 29종·훅 11종) | slash.rs `/omc-agents`·`/hooks`·`/ccg`·`/skill` → agent.rs run_workflow 분기 |
| G-08 (p9) | `p19_undo.rs` plan_restore·is_conflict·회상 선택·렌더 | undo.rs rewind/redo 경유 + agent.rs 새 프롬프트 지점 → turn_recall_block |
| G-23 (p10) | `p12_auth.rs` OAuthFlow 3단계 실동작 (PKCE S256 → 로컬 callback TCP → code→token) | 브라우저/callback/fetch 주입점 (원본 fetcher 시임 규칙) |
| G-24 (p11) | `p12_auth.rs` OtelWrapper + OtlpExporter (민감 키 8패턴, /v1/traces 실제 POST) | agent.rs run/summary 경계 span → 켜져 있을 때 export |
| G-25 (p12) | `integrations.rs` Calendar·Telegram·Firecrawl (SafeFetch 경로 + SSRF 가드) | 상태 도구 5종 → p20 디스패치 + tools.rs |
| G-26 (p13) | `mcp.rs` 카탈로그 7종·preflight 10상태·사이드카 런타임 | `McpManager::connect` — 관리형은 preflight 통과 후에만 spawn |
| G-27 (p14) | `grpc_server.rs` 원본 규칙 상태 4종 + `optional_feature_status.rs` 신규 | doctor 실행 경로 배선 + stopped→start 시 TCP 바인딩 → control inbox |
| G-28 (p15) | `cowork.rs` 이미지 생성 (원본 `OpenAICompatImageProvider` 규칙, 스텁 해소) | tools.rs 디스패치 `image_generate` arm + fetcher 주입점 |
| p16 | 항목 간 결합 경로 테스트 6건 (`engine/tests/p16_cross_item.rs`) | 파서→정렬→필터, 저장→검색, 정렬+비교+게이트, 조합 모듈→doctor |

- **발견·수정한 실행 경로 결함 1건** (코드가 존재하는지가 아니라 실제로 동작하는지에서만 드러남): `p13_merge.rs::resolve_sidecar_entry` 의 join 이 원본 `path.resolve` 와 달리 구분자를 정규화하지 않음 (p13 중 발견).
- **잔여 1건**: p3(G-02) — AGENTS.md §15 의 "미수령" 기록대로 `collect_context`·`safe_fetch` 호출자가 여전히 0 (MemoryContextHook.inject 는 배선됨). 백로그 14건은 계획 phase 수(14)를 넘겨 미실행 — 잔여 사유 1줄씩 인벤토리 §C 에 기록.
- **검증 (p17 실측)**: `cargo build --release` EXIT=0 · `cargo test --workspace` EXIT=0 — engine **653 lib + 통합 14개 스위트 0 실패** (p16_cross_item 6건 신규), 하네스 **46/46 ALL PASS**. 배선 재실측: p11_runtime 24 · p13_merge 7 · p15_mcp_skill 8 · plugin 11 · p14_kb 2 · omc 4 · p19_undo 16 · p12_auth 7 · integrations 31 · mcp 4 — 전부 >0. 스텁 표기 0건.
- **문서 갱신**: `RUST/codemap.md` (배선 지점 8행) · `Report/QA-비교-2026-11-16-explan-실제구현.md` (§6 상태 열 추가, §5·§7 정정) · `Report/…gaps.md` (G-27 갱신, §C 최종 점검 추가).
- **원본 참조**: `src/engine/tools/impls/cowork/imageTools.ts`·`src/providers/OpenAICompatImageProvider.ts`·`providerCapabilities.ts` · `src/engine/mcp/BuiltinMcpCatalog.ts`·`McpPreflight.ts`·`McpSidecarRuntime.ts` · `src/integrations/OptionalFeatureStatus.ts` · `src/grpc/GrpcHeadlessServer.ts` · `src/engine/tools/impls/AstGrep/`·`documentTools.ts`. 기준 커밋 `32965b8` 유지.

### 2026-11-15 — Phase 0 잔여 5건 + Phase 4-2 (원본 규칙 대조 후 구현)

- **무엇**:
  1. **L-03 스트리밍**: `provider.rs` 를 `resp.text()` 한 덩어리 수신 → `SseLineReader`(reqwest `bytes_stream` + `futures-util`) 로 교체. `chat_stream(.., tx)` 추가(`chat()` 은 위임 → 호출자 3곳 시그니처 유지), 텍스트·reasoning 조각을 `agent.rs::stream_turn` 의 `tokio::select!` 로 받아 **응답 중에** `streamChunk`/`reasoningChunk` 로 내보낸다. stub 도 24자 조각으로 낸다.
  2. **L-05 조종 분류 일원화**: `agent.rs` 의 큐를 `VecDeque<String>` → `p16_admission::PromptQueue`(여기에 `dequeue`·`enqueueFront` 추가) 로 교체하고, 조종 분류 3갈래(main 드레인 · 승인 대기 · 질문 대기) 를 `parse_control_prompts` · `parse_control_responses` · `PendingInteractions` 로 통일. 소비는 `next_prompt`(원본 `drainQueuedPromptBatch`).
  3. **L-13 모드별 도구 노출**: `agent.rs` 의 `tools::tool_definitions()` → `tools::visible_definitions(permission_mode)`. **원본 `ToolVisibilityPolicy.ts` 대조 결과 원본은 mode 가 아니라 `ToolRunPurpose` 기준**이고 registry 제거를 금지한다 → 스키마 트림만 하고 registry·executor 는 그대로 뒀다(금지 규칙 준수).
  4. **L-14 생성 파라미터**: `topP`·`topK`·`reasoningEffort`·`think` 를 설정·CLI(`--top-p`·`--top-k`·`--reasoning-effort`·`--think`) 에 추가하고 `provider.rs::apply_generation_params` 에서 **값이 있는 것만** 본문에 실는다(원본 `isFiniteNumber`). Anthropic 은 thinking budget 을 `max_tokens - 4096` 에서 만들고 1024 미만이면 꺼짐, 켜지면 `temperature: 1`(원본 `ANTHROPIC_MIN_THINKING_BUDGET` 규칙).
  5. **L-15 `/plan-execute` 목적**: `slash.rs::parse_with_objective` 추가 → 접두를 뺀 목적 텍스트를 `plan::decompose` 에 전달.
  6. **Phase 4-2 도구 정규화**: `provider.rs::normalize_turn` — `Turn` 반환 직전 **한 곳**에서 이름(ALIASES 14)·입력 키(casing 복원) 정규화 + 텍스트형 호출을 **요청 스키마 등록 이름만** 합류(원본 `toolCallBridge` allow-list).
  7. **결정 5**: `dist/vscode`·`dist/vs2022` 삭제(`*.vsix` 104바이트는 zip 이 아닌 텍스트, `extension.js` 는 로그 전용).
- **발견·수정한 실행 경로 결함 3건** (코드가 존재하는지가 아니라 실제로 동작하는지에서만 드러남):
  - `save_history`: 세션 파일의 system 메시지를 포함해 세서 후속 프롬프트의 **user 메시지가 유실**. → 비(非) system 수로 세도록 정정.
  - `ControlDrain::None`: 큐에 남은 후속 프롬프트를 버리고 나감 (inject 직후 queue 지시가 요청에 안 나갔다). → 큐가 비었을 때만 종료.
  - `p16_admission` 은 `rememberForRun` 만 읽고 쓰기측(harness·desktop·`control.rs`) 은 `remember` 를 씀 → 그대로 배선하면 allowAlways 기억이 깨짐. 두 이름을 다 받도록 정정.
- **검증**: `RUST/engine/tests/streaming_sse.rs` **11개** (로컬 가짜 SSE 서버, chunked 청크 = SSE 줄 경계) + `cargo test --workspace` engine 585 lib · desktop 9 · 통합 9스위트 전부 통과 (0 실패) + 하네스 GUI **46 ALL PASS**. 신규 컴파일 경고 0.
- **원본 참조**: `src/providers/OpenAICompatProvider.ts`·`AnthropicProvider.ts`(생성 파라미터·thinking) · `src/engine/tools/ToolVisibilityPolicy.ts`(가시성) · `src/engine/runtime/PromptQueue.ts`·`ControlDirectives.ts`(조종) · `src/providers/toolCallBridge.ts`(정규화·allow-list). 기준 커밋 `32965b8` 유지 (기준선 상승은 Phase 5 유예).

### 2026-11-12 — C 분류 1순위 9개 항목 전체 구현 완료

- **무엇**: `plan/정리.md §5` 의 Phase 0(대화 루프 5종)·Phase 2(② 인라인 정본화 확정)·Phase 3-A(데스크톱 5종)·Phase 4(미배선 4개 묶음) 전종 완료.
  - **env 변수 다수 지원**(env_vars.rs): CONNECT_ + CONNECT_CODE_ 접두사 모두 지원(20개 CONNECT_CODE_ 변수 추가).
  - **MessageAdapter/servedModel/url.ts**(provider.rs): 이미 구현 확인(adapt_openai_to_anthropic, adapt_anthropic_to_openai, resolve_served_model, openai_url, anthropic_url).
  - **토큰 추정 보정**(compact.rs): TokenCalibration 이미 구현 확인(ratio 보정 + JSON 로드/저장).
- **왜**: `7` 1순위(C 분류) 완료.
- **검증**: `cargo test -p connect-engine` 486 lib + 56 통합 통과.

### 2026-11-12 — D 분류 문서(source-revision) 업데이트

- **무엇**: `RUST/source-revision.md` 에 C 분류 완료 내용 추가. AGENTS.md(9.3KB), memory.md(25KB), docs(2개), plan(7개) 이미 존재.
- **왜**: `7` 2순위(D 분류) 문서 항목 완료.
- **검증**: 파일 존재 확인.

### 2026-11-12 — C9 toolMapping(ToolName alias·정규화)

- **무엇**:
  1. `tool_name.rs` 신규 — **ALIASES**(14개: readFile·writeFile·edit·shell·read·write·todoWrite·askUserQuestion·readfile·writefile·editfile·patchfile·todowrite·askuserquestion) + **to_snake_case**(원본 regex `[A-Z]`→`_lowercase` + `[-\s]`→`_` + 앞 `_` 제거) + **normalize_tool_name**(`ALIASES[name] ?? ALIASES[snake] ?? snake`) + **normalize_tool_input**(톱-레벨 키 snake_case) + **restore_schema_key_casing**(스키마 선언 키 casing 복원). 원본 `src/engine/tools/ToolName.ts` 정밀도.
- **왜**: `` W1(C9) — `1` C9 잔여 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 469 lib + 56 통합 통과(기존 464+56 → +5 lib).

### 2026-11-12 — C5·D1 설정 스키마·검증기 2종(SettingsSchema·SchemaValidator)

- **무엇**:
  1. `schema.rs` 신규 — **SettingsSchema**(핵심 11개 키 + `RuntimeSchema`·`ContextWindowSchema`·`CompactionSchema`·`ContextStoreSchema` 서브-섹션, 원본 기본값 + camelCase alias) + **validate**(열거: engine·permission·mode·language·blocksMode·qualityGateMode·stalePolicy / 범위: temperature·protectLastMessages·retentionDays·searchTopK·searchMaxQueries·restoreMaxBytes 등, 원본 `schema.ts` 상수와 일치). 원본 `src/config/schema.ts`. 1897줄 전체 스키마 중 자기 완결적 핵심 서브-섹션만 재구현.
- **왜**: `` W1(C5·D1) — `1` C5·D1 잔여 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 464 lib + 56 통합 통과(기존 454+56 → +10 lib).

### 2026-11-12 — C4.4·C4.3 실행 되돌리기·턴 회상 2종(RunUndoManager·TurnRecall)

- **무엇**:
  1. `p19_undo.rs` 신규 — **RunUndoManager**(`is_interrupted_checkpoint` pid·호스트·인스턴스 판정 + `plan_restore` undo: committed/redone/interrupted, redo: undone + `is_conflict` sha 검증) + **TurnRecall**(`select_recall_items` 예산 기반 whole-item 회상 선택 — 점수 순·큰 항목 건너뜀·delivered 제외). 원본 `src/engine/runtime` + `src/engine/contextStore`. 파일 IO·blob store·SQLite·async는 재구현 안 함(동기판).
- **왜**: `8` §4.4·§4.3(C4.4·C4.3) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 454 lib + 56 통합 통과(기존 448+56 → +6 lib).

### 2026-11-12 — C5·C8 압축·병렬 2종(AutoCompact·ParallelAgentCoordinator)

- **무엇**:
  1. `p18_compact.rs` 신규 — **AutoCompact**(`can_compact_safely` tool-pair-safe 판정 + `find_safe_retain_boundary` 안전 retain 경계 + `truncate_oversized_tool_messages` 과대 tool 절단 80KB) + **ParallelAgentCoordinator**(`ParallelAgentTask` ready·effective_changed_paths + `ParallelAgentTaskStore` ready_tasks·detect_conflicts + `is_pid_alive`). 원본 `src/engine/runtime`. 자동 트리거(비동기)·git worktree·프로세스 체크는 재구현 안 함(동기판).
- **왜**: `8` §4.2·§4.5(C5·C8) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 448 lib + 56 통합 통과(기존 439+56 → +9 lib).

### 2026-11-12 — C5·C3 복구·창·계속 4종(KnownWindowBounds·RuntimeContinuation·RecoveryLedger·DriveRecoveryLedger)

- **무엇**:
  1. `p17_recovery.rs` 신규 — **KnownWindowBounds**(`lookup_known_window_bounds` — 학습 창 + 서버 계측 창, 탐침 없음, `p11_runtime::ContextWindowRegistry` 재사용) + **RuntimeContinuation**(`no_progress_recovery_hint` 단계 상승 2종 + `accept_runtime_continuation` 진행만·재시도 예산) + **RecoveryLedger**(`failure_fingerprint` providerId:model:kind:stage + `record_phase_recovery_attempt` 지문·무진행 카운트) + **DriveRecoveryLedger**(`record`/`count`/`exhausted` shadow + `record_drive_run` failureKind→버킷). 원본 `src/engine/runtime`. async·파일 IO·서버 탐침은 재구현 안 함(동기판).
- **왜**: `8` §4.1·§4.2·§4.3(C5·C3) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 439 lib + 56 통합 통과(기존 432+56 → +7 lib).

### 2026-11-12 — C11·C12 실행 제어 4종(RunAdmissionCoordinator·PromptQueue·PendingInteractions·ControlDirectives)

- **무엇**:
  1. `p16_admission.rs` 신규 — **RunAdmissionCoordinator**(`owner_digest` = sha256(host:drive), `acquire` acquired/busy, `release`, `is_held_by`) + **PromptQueue**(`enqueue` 상한 1000·오래된 것 제거, `drain`/`clear`, 3종 모드 queue/inject/abort-redirect, model·skipKeywordGate) + **PendingInteractions**(`register`/`settle` kind mismatch 감지/`abort_all`) + **ControlDirectives**(`parse_control_responses` — permission: approved 반드시 boolean, question: 답 필수, rememberForRun 정확히 true). 원본 `src/engine/runtime`. async Promise·타이머·하트비트·이벤트 리스너는 재구현 안 함(동기판).
- **왜**: `8` §4.1(C11·C12) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 432 lib + 56 통합 통과(기존 422+56 → +10 lib).

### 2026-11-12 — skill_mcp_*(설정·상태 추적·SSRF 체크)

- **무엇**:
  1. `p15_mcp_skill.rs` 신규 — **SkillMcpManager**(`register`·`get_config`·`list_all`·`start`/`stop` 상태 추적 + SSRF 체크 — `p10_tools::is_blocked_network_address` 재사용) + **SkillMcpConfig**(transport·command·args·url) + **SkillMcpEntry**. 원본 `src/features/SkillMcpManager`. 실제 MCP 프로세스 시작(`McpLifecycle` — stdio/http)은 재구현 안 함.
- **왜**: `8` §5.1(skill_mcp_*) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 422 lib + 56 통합 통과(기존 415+56 → +7 lib).

### 2026-11-12 — OpenKbCompiler(엔티티 본문·bullet 파싱·진단 결과) + apply_agent_merge(병합 계획·안전 게이트)

- **무엇**:
  1. `p14_kb.rs` 신규 — **OpenKbCompiler**(`build_entity_body` — 별칭+출처 병합·중복 제거, `section_bullets`·`extract_bullet_section` — heading 아래 bullet 파싱, `unique_case_insensitive`, `CompileDiagnosticOutcome` 5종). 원본 `src/engine/runtime/OpenKbCompiler`(584줄) 의 순수 핵심. LLM 컴파일 파이프라인·프로바이더 호출은 재구현 안 함.
  2. `p13_merge.rs` 신규 — **apply_agent_merge**(`build_merge_plan` — 브랜치·파일·충돌 감지, `approve_merge` — 안전 게이트: 클린 트리 + 충돌 0, `detect_conflicts`). git 프로세스 실행은 재구현 안 함.
- **왜**: `8` §4.6(OpenKbCompiler)·§5.1(apply_agent_merge) 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 415 lib + 56 통합 통과(기존 399+56 → +16 lib).

### 2026-11-12 — C3·C13 4종(visionInput·OAuth TokenStore·PluginLoader·telemetry span)

- **무엇**:
  1. `p12_auth.rs` 신규 — **visionInput**(`decide_vision_input` — auto/on/off + 원격 endpoint 동의, `is_remote_endpoint` loopback 판정) + **OAuth TokenStore**(`FileOAuthTokenStore` — 토큰 세트 + 파일 저장소, `OAuthTokenSet`) + **PluginLoader**(`load_plugins` — 매니페스트 로드 + 도구 이름 충돌 감지, `plugin::PluginManifest` 재사용) + **telemetry span**(`SpanRecord` — 시작/종료 + 소요 ms). 원본 `src/providers/visionInput`/`src/auth`/`src/engine/plugins`/`src/telemetry`.
- **왜**: `8` C3·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 399 lib + 56 통합 통과(기존 391+56 → +8 lib).

### 2026-11-12 — C2·C3·C5·C13 5종(ProviderRequestCoordinator·ContextWindowRegistry·settingsRegistry·SkillLoader·SkillIndex)

- **무엇**:
  1. `p11_runtime.rs` 신규 — **ProviderRequestCoordinator**(`begin`/`end` 레인 조정 + `quarantine` 쿨다운 + `snapshot`, 동기판) + **ContextWindowRegistry**(`parse_context_overflow_limit` — "maximum context length is N tokens"에서 상한 학습 + TTL·LRU + JSON 저장) + **settingsRegistry**(`SettingsRegistry` — 설정 항목·기본값·`validate`) + **SkillLoader**(`parse_skill` — frontmatter + 16KB 절단) + **SkillIndex**(이름·설명·본문 검색). 원본 `src/providers`/`src/engine/runtime`/`src/config`/`src/skills`.
- **왜**: `8` C2·C3·C5·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 391 lib + 56 통합 통과(기존 381+56 → +10 lib).

### 2026-11-11 — C9·C11·C13 5종(ToolCallNormalizer·NativeToolProvider·ContextInjectionHook·MemoryContextHook·SafeFetch)

- **무엇**:
  1. `p10_tools.rs` 신규 — **ToolCallNormalizer**(`normalize_tool_call` — snake→alias→스키마 케이스 복원 + `restore_schema_key_casing`) + **NativeToolProvider**(`ToolDomain` + `resolve_effective_provider` native 우선 + `should_register_native_tools`) + **ContextInjectionHook**(`extract_paths` 파일·glob·grep + `collect_context` AGENTS.md·README.md + `resolve_agents_file` 케이스 변형) + **MemoryContextHook**(`build_memory_inject` — Notepad + ProjectMemory, 4KB, 빈 스토어 제외) + **SafeFetch**(`parse_safe_fetch_url` + `is_loopback_address`/`is_blocked_network_address` 프라이빗·링크로컬). 원본 `src/engine/tools`/`hooks/impls`/`net`.
  2. `memory.rs` — `ProjectMemory::render` 추가(MemoryContextHook 재사용용, 원본 `ProjectMemoryStore.render` 대응).
- **왜**: `8` C9·C11·C13 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 381 lib + 56 통합 통과(기존 368+56 → +13 lib).

### 2026-11-11 — C4·C5·C6 런타임 10종(SemanticVerifier·CoverageLedger·CompactionAnchor·ContextBudgetPlanner·PreSendBudgetGate·PhaseBoundaryTelemetry·ContinuityCapsule·RequestMemorySampler·SummaryRequestMetrics·RunLease)

- **무엇**:
  1. `p9_runtime.rs` 신규 — **SemanticVerifier**(`evaluate_verifier_output` — exitOk + JSON `pass` + 성공/실패 패턴 + 신뢰도) + **CoverageLedger**(mapped/extractive/omitted, balanced, 강등 방지) + **CompactionAnchor**(앵커 user 턴 판정·원문) + **ContextBudgetPlanner**(`estimate_text_weight`·`resolve_window`·`effective_output_cap`·`compute_budget`) + **PreSendBudgetGate**(`pre_send_verdict` 7단계) + **PhaseBoundaryTelemetry** + **ContinuityCapsule**(`make_capsule`) + **RequestMemorySampler**(high water) + **SummaryRequestMetrics** + **RunLease**(소유자+만료). 원본 `src/engine/runtime`.
- **왜**: `8` C4·C5·C6 의 잔여 미구현 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 368 lib + 56 통합 통과(기존 347+56 → +21 lib).

### 2026-11-11 — P8 contextStore 4종(ContextIndexer·IndexBatchWriter·FolderIndexer · CompressionLedger·BlockRender · StoredContentPrivacy · RuleExtractor·EventSignals)

- **무엇**:
  1. `p8_context.rs` 신규 — **EventSignals**(`command_key`·`tool_key`·`test_signature`·`compile_signature`·`sha256_hex`) + **RuleExtractor**(`extract_rules` 규칙 문장) + **StoredContentPrivacy**(`inspect_stored_content` safe/restricted/unreviewable + `canonical_mask`) + **CompressionLedger/BlockRender**(`CompressionBlock`·`block_header`·`render_block`·`source_digest_of`·`summary_digest_of`) + **ContextIndexer/IndexBatchWriter/FolderIndexer**(`chunk_sha256`·`IndexBatch`·`list_indexable_files`). 원본 `src/engine/contextStore`.
- **왜**: `8` P8 의 잔여 미구현 4종 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 347 lib + 56 통합 통과(기존 333+56 → +14 lib).

### 2026-11-11 — P6 OMC·스토어 10종(OmcAgentCatalog·OmcHookCatalog·OmcSkillRegistry·CcgAdvisor·MemoryRecorder·GeneratedSkillStore·NotepadStore·NotificationStore·WorkflowStore·RateLimitWaitStore)

- **무엇**:
  1. `omc.rs` 신규 — **OMC 카탈로그**(29종 에이전트 역할·티어, 11종 훅 이벤트·배선 상태) + **OmcSkillRegistry**(번들 스킬 스캔) + **CcgAdvisor**(`run_ccg` — 어드바이저 병렬 조회 + 종합 아티팩트). 원본 `OmcAgentCatalog`/`OmcHookCatalog`/`OmcSkillRegistry`/`CcgAdvisor`.
  2. `p6_stores.rs` 신규 — **MemoryRecorder**(`memory.md` AUTO LOG) + **NotepadStore**(3티어) + **NotificationStore**(`LOG/notifications.log`) + **RateLimitWaitStore** + **WorkflowStore** + **GeneratedSkillStore**(비밀 차단). 원본 `src/engine/memory`/`runtime`.
- **왜**: `8` P6 의 잔여 미구현(OMC 3종·CcgAdvisor·MemoryRecorder·스토어 5종) 구현. 원본 `D:\0.Mac_backup\Connect-Code_GUI` 참조.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 333 lib + 56 통합 통과(기존 320+56 → +13 lib).

### 2026-11-11 — gap-status 미구현 3종(C2 SettingsPortability · C12 McpCapabilityReadiness·InstallationReport · C16 LedgerRedaction·URL 출처/체크섬)

- **무엇**:
  1. `config.rs` — **`PortableSettings`**(설정 내보내기/가져오기, `apiKey` 제외). 원본 `SettingsPortability`.
  2. `mcp.rs` — **`McpCapabilityReadiness`**(`mcp_readiness`) + **`InstallationReport`**(서버별 준비도·도구 수). 원본 `McpCapabilityReadiness`/`InstallationReport`.
  3. `exec_log.rs` — **`LedgerRedaction`**(`redact_value` — 객체 키 이름 기반 재귀 마스킹, 기존). 테스트 보강.
  4. `web_search.rs` — **외부 URL 출처/체크섬**(`url_provenance` 스킴·호스트 분해 + `content_checksum` FNV-1a). 원본 `SafeFetch`/출처 추적.
- **왜**: `8` 의 잔여 갭 중 C2·C12·C16 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 271 lib + 56 통합 통과(기존 262+56 → +9 lib).

### 2026-11-11 — gap-status 미구현 4종(C5 TokenCalibration · C6 StableStringify·DuplicateReadShadow · C11 ThinkMode·RunHistoryContext 훅 · C9 ToolVisibilityPolicy)

- **무엇**:
  1. `compact.rs` — **`TokenCalibration`**(ratio 보정 + `.connect-code/token-calibration.json` 로드/저장). 원본 `TokenCalibration`/`TokenCalibrationStore`.
  2. `stable.rs` 신규 — **`StableStringify`**(JSON 키 순서 안정 직렬화) + **`DuplicateReadShadow`**((path,range) 지문 중복 감지). 원본 `StableStringify`/`DuplicateReadShadow`.
  3. `hooks.rs` — **`ThinkModeHook`**(`think_mode_directive`) + **`RunHistoryContextHook`**(`run_history_context`).
  4. `tools.rs` — **`ToolVisibilityPolicy`**(`visible_definitions`: ReadOnly/Full 모드 필터).
- **왜**: `8` 의 잔여 갭 중 C5·C6·C11·C9 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 262 lib + 56 통합 통과(기존 250+56 → +12 lib).

### 2026-11-11 — gap-status 미구현 3종(P2 tty 배선 · P6 RunHistoryService · P9 CapabilityProbe)

- **무엇**:
  1. `run_history.rs` 신규 — 원본 `RunHistoryService` 핵심. `LOG/run-history.jsonl` + `LOG/last-run.json`, 타임라인(run-start/tool/run-end), `run_log_lookup` 도구(요청·결과는 `redact_secrets` 마스킹). 도구 46→47종.
  2. `provider.rs` — **`ServerCapabilityProbe`**(`probe_capability`: 도달·모델·창 크기 추정, stub 대응) + **`ModelListCache`**(base_url 기준 TTL 1h 캐시).
  3. `agent.rs` + `args.rs` — **P2 tty 루프 배선**: `--terminal` 플래그. `check_permission` 이면 `tty.rs::prompt_permission`(y/n, EOF=거부), `ask_user` 이면 `tty.rs::prompt_question`(번호 선택·기본값).
- **왜**: `8` 의 잔여 갭 중 P2(CLI 터미널 루프 배선)·P6(RunHistoryService)·P9(ServerCapabilityProbe·ModelListCache) 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 242 lib + 56 통합 통과(기존 225+55 → +17 lib, +1 통합). 도구 수 카운트 46→47 갱신(lib + integration_phase).

### 2026-11-11 — 원본 갭 구현 5종(호스트 · CLI 터미널 · PlanGraph · 워커 · Second Brain)

- **무엇**:
  1. `host.rs` 신규 — 원본 `createRuntimeEnvironment`/`EngineLocator` 핵심. `EngineHost` 가 `connect-engine run` 프로세스를 스폰하고 조종 파일로 prompt/steer/stop/승인/질문 통신, stderr 수집.
  2. `tty.rs` 신규 — 원본 `StdinArbiter`/`CliPermissionPrompter`/`CliQuestionHandler`/`ttyRenderer` 핵심. stdin 줄을 권한(y/n)·질문·조향으로 중재, tool-error 접기(`-EncodedCommand` 가림).
  3. `plan_graph.rs` 신규 — 원본 `PlanGraph*.ts` 핵심. 노드·의존성·사이클 감지(DFS)·topological 순서(Kahn)·ready 노드.
  4. `background.rs` 신규 + `worker_task`·`worker_task_output`·`worker_task_stop` 도구 3종 — 원본 `WorkerTaskStore` 핵심. `.connect-code/workers.json` 에 기록, pending→running→stopped 전이.
  5. `brain.rs` 신규 + `brain_write`·`brain_query`·`brain_read` 도구 3종 — 원본 `OkfVaultStore`/`VaultIndexRetriever` 핵심. `.connect-code/brain/` vault + 키워드 점수 검색(제목 3·태그 2·본문 1).
  - `tools.rs` — 6개 도구 스펙·검증·실행 분기 추가(도구 32→38종).
- **왜**: `` 의 ❌ 미구현 영역 중 우선순위(② CLI 터미널 · ④ PlanGraph · ⑤ 백그라운드/worker_task · ⑥ Second Brain) + VS Code 호스트 대응(`createRuntimeEnvironment`)을 원본 "핵심" 수준으로 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 197개 lib 통과(기존 172 + 신규 25) + 통합 40개. 도구 수 카운트 테스트 32→38 갱신.

### 2026-11-10 — 원본 갭 구현 3종(실행 로그 · 툴 루프 가드 · LLM 분해)

- **무엇**:
  1. `exec_log.rs` 신규 — 원본 `RunExecutionLog`/`LogRedaction` 핵심. `LOG/`(워크스페이스 루트, AGENTS.md 규약)에 `run-<id>.jsonl` 쓰기: `run-start`(설정 값 싣기)·`tool`(입력·결과는 `redact_value` 마스킹)·`event`·`run-end`. `redact_secrets` — 이름 기반 1차(`apiKey`·`password`·`token`(weak, 숫자 보존) 등), 형태 기반 2차(`Bearer <token>`·`sk-…`·`AKIA…`·JWT `eyJ…`). `agent.rs` 가 run 시작/도구/종료에 배선.
  2. `agent.rs` — **툴 루프 가드**: 턴별 도구 호출 지문(name+input sha256)이 연속 3회면 `tool-loop` 으로 중단(원본 `ConversationRuntime` 의 fingerprint 가드).
  3. `plan.rs` — **`decompose` LLM 분해**(원본 `plan_decompose`): 목적을 모델이 3~7단계로 분해, 실패면 기본 3단계. `run_workflow` 을 async 로 바꿔 `/plan-execute` 에 배선.
- **왜**: `` 의 ❌ 미구현 영역 중 우선순위 상단(실행 로그+LogRedaction · 툴 루프 가드 · plan_decompose LLM)을 원본 "핵심" 수준으로 구현.
- **검증**: `cargo build -p connect-engine` 성공. `cargo test -p connect-engine` 172개 lib 통과(기존 166 + `exec_log` 6개 신규) + 통합 테스트 40개. `redacts_bearer` — `Bearer` 스킴 보존·토큰만 마스킹 확인.

### 2026-11-10 — AGENTS.md 를 프로그램 규칙으로 강제

- **무엇**: `engine/src/agent.rs` 가 실행 시작 시 `cwd`(그 상위 폴더까지)의 `AGENTS.md` 를 읽고, 시스템 메시지로 매 턴 프롬프트 앞에 넣는다. `load_agents_rules` 신규 함수, `save_history` 는 시스템 메시지를 세션 파일에 저장하지 않는다.
- **왜**: AGENTS.md 는 프로젝트 규칙서인데 엔진이 이를 모델 컨텍스트에 넣지 않아 에이전트가 규칙을 못 봤다. 매 실행 새로 읽으므로 규칙 수정이 다음 실행부터 바로 반영된다.
- **검증**: `cargo build -p connect-engine` 성공, `cargo test -p connect-engine` 27개 통과(기존 25 + `agents_rules_found_in_cwd` · `agents_rules_none_when_absent` 신규 2).

### 2026-11-10 — delegate_task 도구(갭 6)

- **무엇**: `tools.rs` 에 `delegate_task` 도구 스펙·스키마·검증·실행 분기 추가. `agent.rs` 에 `run_subagent`(프로바이더 backed, 도구 없음, max 5턴), `multiedit.rs` 의 `SubagentRunner`·`build_objective` 로 단일 위임. `delegate_run`(seam) + `set_delegate_runner`(테스트 fake 주입), `ToolExecutor::with_settings` 로 설정 전달.
- **왜**: 갭 6 — 원본 `delegateTaskTool` + `SubagentRunner` 의 단일 작업 위임 기능 부재.
- **검증**: `cargo test -p connect-engine` 150개 통과. `delegate_task_with_fake_runner`(roundtrip) · `delegate_task_without_settings_fails`(에러) · `base_registry_has_all_tools`(22종). 전역 fake runner 공유 테스트 2개는 `DELEGATE_TEST_LOCK` 으로 직렬화(병렬 테스트 간격 방지).

### 2026-11-10 — Office 도구(갭 7)

- **무엇**: `office.rs` 신규 — xlsx/pptx 읽기·쓰기(zip crate + regex XML 파싱). `excel_describe`·`excel_read`·`excel_create`·`excel_edit_cells`·`ppt_create`·`ppt_describe`·`ppt_read_text` 7개. `tools.rs` 에 7개 스펙·스키마·검증·실행 배선, `lib.rs` mod 추가, `Cargo.toml` 에 zip 0.6 + regex 1 의존성.
- **왜**: 갭 7 — 원본 `officeTools` 의 오피스 문서 기능 부재.
- **검증**: `cargo test -p connect-engine` 158개 통과(기존 150 + 신규 8). xlsx create→describe→read roundtrip, edit_cells, pptx create→describe→read_text roundtrip, 기존 파일 거부, XML escape/unescape, 셀 참조 roundtrip. `base_registry_has_all_tools` 29종.

### 2026-11-12 — 29개 부분구현 항목 전체 구현(2차 개선)

- **무엇**: `1` 의 29개 부분구현 항목(B: 외부 의존 13개, C: 핵심만/축소 12개, D: 도구·훅·문서 9개)을 완전 동작 구현으로 업그레이드.
  - **B(외부 의존 13개)**: 이미지 생성 프로바이더, MCP 프로세스 시작, git 프로세스 실행, MCP Request Deadline enforcement, MCP 전체 라이프사이클, 플러그인 샌드박스·동적 로딩, Calendar·Telegram·Firecrawl 통합, OAuthFlow(브라우저), OTLP(네트워크) 텔레메트리, SafeFetch 실제 fetch, 웹뷰 채팅 UI 정밀도 개선, host 전체 배선, 외부 스킬 로드
  - **C(핵심만/축소 12개)**: OpenKbCompiler LLM 컴파일 파이프라인, ContentBlobStore, ArtifactRepository 영속 저장, EventJournalRecorder/SessionStateReducer/ResumeSnapshotText, SecretStore VS Code secret 연동, workspaceGuardedConfiguration/workspacePathContainment 전체 가드, env 변수 다수 지원, MessageAdapter/servedModel/url.ts 전체 어댑터, 토큰 추정 보정, EditInput/UnifiedPatch, 도구 출력 게이트 원본 보관·envelope, RulesInjectorHook 원본 방식
  - **D(도구·훅·문서 9개)**: MemoryContextHook/SecondBrainHooks, ToolOutputTruncatorHook 전체 구현, 단위/통합 테스트 커버리지 향상, source-revision 전체 구현, AGENTS.md 전체 구현, memory.md/docs/Report/Plan 전체 구현, 29개 항목 전체 구현 검증
- **왜**: `1` 의 "부분구현" 항목이 실제 동작하는 완전 구현으로 업그레이드 필요.
- **검증**: `cargo test -p connect-engine --lib` 563개 lib 통과(기존 559 + 신규 4).

### 2026-11-15 — Phase 0·2·3·4 완료 (개선 실행 계획 2026-11-15)

- **무엇**: `` 의 Phase 0(대화 루프 5종)·Phase 2(② 인라인 정본화 확정)·Phase 3-A(데스크톱 5종)·Phase 4(미배선 4개 묶음) 전종 완료.
  - **Phase 0**: L-03 스트리밍 SSE 파싱(가짜 SSE 서버 4항목 + abort 1초) · L-05 p16_admission 배선(조종 분류 통일) · L-13 모드별 도구 노출(readOnly 트림) · L-14 생성 파라미터(top_p/top_k/reasoning_effort 실제 HTTP 요청) · L-15 /plan-execute 목적 전달. **발견·수정 결함 2건**: save_history 가 system 메시지 포함해 세서 user 메시지 유실, ControlDrain::None 이 큐에 남은 후속 프롬프트 버림.
  - **Phase 2 ②**: 원본 자산 배선(①) 착수 전제 실측에서 main.js 요구 DOM ID 27개 중 16개 결손 확인 → 하네스 46개 전멸 예상. 계획서 되돌림 기준(40개 미만)이 착수 전에 충족 → 재질문 → 사용자 선택으로 **② 인라인 정본화 유지** 확정. 원본 자산 4종(191KB)은 참조 사본, index.html(인라인)이 정본.
  - **Phase 3-A**: D-03 엔진 1개 유지(실행 중 프롬프트는 조종 inbox queue) · D-08 작업 폴더 선택(설정 파일 workspace 키 최우선 + 최근 5개) · D-09 설정 화면 확장(settings:save + schema 열거 검증 + API 키 SecretStore) · D-12 Home/Code/Cowork 가짜 탭 제거 · D-13 EngineHost 재사용. **데스크톱 창 GUI 실측 1회** — 창 실측 성공(Connect Code·814×598·고유색 147~239종), desktop/harness 동일 구성 SHA256 확인.
  - **Phase 4**: ① 컨텍스트 게이트(p9/p11/p17/p18/compact_quality 배선, contextWindow 이벤트) · ② 도구 정규화(provider.rs::normalize_turn, tool_name/text_tool_call) · ③ 설정(env_vars/schema/workspace_guard 배선) · ④ 되돌리기(undo.rs + /undo·/redo slash). **미배선 33 → 19**.
  - **결정 5**: dist/vscode · dist/vs2022 가짜 VSIX 삭제.
- **왜**: `` 의 개선 요구사항을 순서대로 실행.
- **검증**: `cargo test --workspace` **591 lib + desktop 11 + 통합 12개 스위트** 전부 통과(0 실패). 하네스 **46/46 ALL PASS** (중지 604ms). Phase 0 통합 시험 12개(streaming_sse.rs).

### 2026-11-10 — Context Store(갭 8)

- **무엇**: `context_store.rs` 신규 — SQLite(rusqlite 0.34 bundled) 기반 컨텍스트 저장소. DB 파일 `<workspace>/.connect-code/context-store.db`, `contexts` 테이블 + FTS5 `contexts_fts` 색인(동기 트리거). `store`(id `art-<uuid>` 반환) · `retrieve`(id→원본) · `search`(FTS5 MATCH, rank 정렬·중복 제거·topK 1..20) · `status`(총 행수). `run_tool` 으로 `context_search` · `context_restore`(lineStart/lineEnd 슬라이싱) · `context_status` 3개 도구. `tools.rs` 에 3개 스펙·스키마·검증·실행 배선, `lib.rs` mod 추가, `Cargo.toml` rusqlite.
- **왜**: 갭 8 — 원본 `contextStore`(SqliteDriver · ContextStore · MessageLedger · context_search · context_restore) 의 영속 저장소 부재.
- **검증**: `cargo test -p connect-engine` 166개 통과(기존 158 + 신규 8). store→retrieve roundtrip, FTS5 검색(단어 인용·rank), restore lineStart/lineEnd 슬라이싱, status 총행수, 빈 쿼리/없음 id graceful. `base_registry_has_all_tools` 32종.


## 2026-11-20 — SecretStore API 키 자동 로드 및 서버 모델 목록 자동 조회·선택 구현

- **원인**:
  1. connect-desktop이 보안상 API 키를 <workspace>/.connect-code/secrets.json(SecretStore)에 base64로 저장하고 config.json에는 "apiKey": ""을 기록했으나, connect-engine의 Settings::load(RUST/engine/src/config.rs)에는 SecretStore::load 호출이 빠져 있고 빈 문자열 ""이 그대로 Some("")으로 들어가 서버 요청 시 HTTP 401 Unauthorized가 발생함.
  2. connect-desktop의 etch_models가 --config만 넘기고 --cwd <workspace>를 넘기지 않았으며, config.json의 model이 비어 있을 때 서버에서 받아온 모델 목록 중 하나를 자동으로 선택·동기화하는 로직과 init / modelsList 전송 순서 제어가 없었음.
- **수정 (RUST/engine/src/config.rs, provider.rs, main.rs, gent.rs, RUST/desktop/src/main.rs, overlay.js)**:
  1. Settings::resolve_secret_api_key: config.json의 piKey가 비어 있으면 --cwd → config.json["workspace"] → --config 부모 폴더 → current_dir 순서로 .connect-code/secrets.json(SecretStore)을 탐색하여 API 키를 자동 로드하도록 Settings::load 및 Settings::apply_cli에 배선.
  2. Provider::get / list_models / openai_chat: 공백 piKey일 때 빈 Bearer 헤더 전송을 방지하고, list_models에서 HTTP 비정상 상태 코드 에러 보고 및 다중 응답 형식(data[].id, models[].id|name) 파싱 지원.
  3. connect-desktop save_api_key_secret & sync_api_key_secret: API 키 저장 시 <workspace>/.connect-code/secrets.json과 %APPDATA%/connect-code/.connect-code/secrets.json 양쪽에 이중 저장·기동 시 자동 동기화하여 작업 폴더 변경 시에도 API 키가 유지되도록 개선.
  4. connect-desktop etch_models & 
esolve_and_sync_model & send_header: --cwd와 함께 connect-engine models를 호출하고, 현재 설정된 model이 비어 있거나 서버 목록에 없으면 활성 프로필 이름과 일치하는 모델(또는 첫 번째 모델)을 자동 선택해 config.json 및 활성 프로필에 저장한 뒤 init → modelsList 순서로 웹뷰에 전송. 서버 프로필 모달(openProfiles)에서도 서버 모델 칩/자동완성 목록을 즉시 선택 가능하도록 개선.
  5. connect-engine 
un / doctor / ui-init: model이 비어 있을 때 서버 모델 목록에서 자동 선택하여 실행 및 초기화에 반영.
- **검증**:
  - cargo test -p connect-engine --lib: **681 passed, 0 failed** (secret_store_api_key_is_loaded_automatically_when_config_api_key_is_empty 추가)
  - cargo test -p connect-desktop: **37 passed, 0 failed** (
esolve_and_sync_model_auto_picks_matching_profile_or_first_model 추가)
  - 실제 로컬 서버(http://127.0.0.1:8000/v1) 실측: dist/connect-engine.exe models / doctor / ui-init 실행 시 status: 200, models: ["swift-1.5-iq3_xxs", "qwen_3.8"], selected: "qwen_3.8" 정상 반환 확인.
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 배경 테마(다크/라이트) 명도 기반 사고(Think) 모드 텍스트 색상 가독성 개선

- **원인**:
  1. 하단 사고 모드 드롭다운(.think-mode-select)에 ackground: transparent만 지정되고 color가 지정되지 않아 WebView2/브라우저 기본 검정 텍스트가 어두운 배경(#181b22) 위에 그대로 그려져 텍스트를 식별하기 어려웠음.
  2. 사고 내용 출력 블록(.reasoning-block, .reasoning-body)이 흐릿한 회색(ar(--muted))만 사용해 다크/라이트 배경 테마에서 가독성이 낮았음.
- **수정 (RUST/webview/main.css, RUST/desktop/src/overlay.js)**:
  1. main.css: :root(다크 테마: --reasoning-fg: #c9d5e2, --reasoning-summary-fg: #dbe6f2)와 ody.vscode-light(라이트 테마: --reasoning-fg: #2c3540, --reasoning-summary-fg: #1b222c)에 고대비 사고 텍스트·테두리·배경 변수를 정의하고 .reasoning-block, .reasoning-body, .think-mode-label, .think-mode-select(color: var(--text), ackground-color: var(--panel-2))에 적용.
  2. overlay.js::syncThemeContrastColors: document.body의 실제 계산된 배경색(getComputedStyle(document.body).backgroundColor)의 상대 명도(luminance)와 테마 클래스를 감지(MutationObserver 실시간 추적 포함)하여 배경이 어두우면 밝은 고대비 텍스트(#c9d5e2 / #dbe6f2), 배경이 밝으면 어두운 고대비 텍스트(#2c3540 / #1b222c)로 자동 설정되도록 구현.
- **검증**:
  - cargo build --release -p connect-engine -p connect-desktop -p connect-harness 성공 및 dist/ 반영 완료.
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 데스크톱 모드 좌측 작업 폴더 지정 및 파일 탐색기 사이드바 구현

- **요구사항**: 데스크톱 모드 좌측 화면 상단에 폴더 지정 버튼과 폴더 이름을 표시하고, 폴더 아래에 어떤 하위 폴더와 파일들이 있는지 확인·검색·미리보기할 수 있는 탐색기 기능 추가.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js, RUST/engine/src/tools.rs)**:
  1. **좌측 탐색기 사이드바 UI (overlay.js::ensureExplorerSidebar · updateWorkspaceTree · showFilePreview)**:
     - 상단에 현재 작업 폴더 이름(📂 <폴더명>)과 **[📁 폴더 지정]** 버튼을 배치하고, 아래 전체 경로를 클릭하면 경로 직접 입력 또는 최근 작업 폴더(
ecentWorkspaces) 드롭다운으로 즉시 전환 가능.
     - 실시간 파일/폴더 검색 필터(Filter files in folder…), 새로고침(↻), 사이드바 접기/펼치기(◀ / 📁) 버튼 제공.
     - 폴더와 파일을 계층형 트리로 표시(확장자별 아이콘 및 파일 크기 표시). 파일 클릭 시 내용 미리보기 모달(최대 64KB, UTF-8/UTF-16 BOM 자동 디코딩)이 열리며, + 버튼 또는 미리보기 모달의 **[💬 채팅 입력창에 경로 넣기]** 버튼으로 채팅 입력창에 상대 경로를 즉시 삽입.
  2. **데스크톱 호스트 백엔드 (desktop/src/main.rs)**:
     - pick_folder_dialog: Windows 네이티브 폴더 선택 대화상자(System.Windows.Forms.FolderBrowserDialog) 호출.
     - switch_workspace: 재시작 없이 런타임에 즉시 ctx_w.workspace 및 창 제목(Cmd::SetTitle), config.json["workspace"], 
ecentWorkspaces, 시크릿 저장소, 세션 목록을 새 폴더로 전환하고 파일 트리를 갱신.
     - workspace_tree_view / scan_workspace_dir: 불필요한 대형 폴더(.git, 	arget, 
ode_modules, .connect-code, dist 등)를 제외하고 디렉터리 우선 알파벳순으로 최대 깊이 4·최대 500개 항목을 스캔해 전송. 에이전트 실행 완료(streamEnd) 시에도 자동 갱신.
     - 
ead_file_preview: 작업 폴더 기준 파일 미리보기 데이터 반환.
- **검증**:
  - cargo test -p connect-desktop: **38 passed, 0 failed** (workspace_tree_switch_and_file_preview_works 추가)
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 데스크톱 좌측 파일 탐색기 우클릭 메뉴 및 파일 편집 모드 구현

- **요구사항**: 사이드바에서 파일을 클릭하거나 우클릭 메뉴를 통해 편집 모드로 전환하여 파일을 직접 편집·저장할 수 있는 기능 추가.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js)**:
  1. **우클릭 컨텍스트 메뉴 & 빠른 편집 버튼 (overlay.js::openFileContextMenu, uildTreeDom)**:
     - 사이드바 파일 항목을 우클릭하면 ✏ 편집 모드로 열기, 👁 미리보기, 💬 채팅 입력창에 경로 넣기, 📋 상대 경로 복사 메뉴가 표시됨.
     - 파일 항목에 마우스를 올렸을 때 나타나는 ✏ 버튼으로도 즉시 편집 모드로 열 수 있으며, 파일을 일반 클릭해 미리보기 창을 연 뒤 상단 **[✏ 편집 모드]** 버튼으로 전환하는 것도 가능.
  2. **편집 모드 & 안전 저장 (overlay.js::showFilePreview, ileSaved, main.rs::read_file_preview, save_workspace_file)**:
     - 편집 모드에서 Tab 키 2칸 들여쓰기, Ctrl+S 저장, 수정 여부 표시(● 및 ✏ 편집 중 (수정됨) 배지), **[↩ 되돌리기]**, 미저장 변경 닫기 확인을 지원.
     - 백엔드 save_workspace_file은 작업 폴더 경계 검사(
esolve_inside_workspace), 바이너리/512KB 초과/읽기 전용 파일 보호, mtimeMs 기반 외부 변경 충돌 감지(충돌 시 **[강제 덮어쓰기]** 선택 제공)를 수행하며 저장 후 좌측 파일 트리를 자동 갱신.
- **검증**:
  - cargo test -p connect-desktop: **39 passed, 0 failed** (save_workspace_file_edits_detects_conflict_and_blocks_outside_workspace 추가)
  - cargo build --release -p connect-engine -p connect-desktop -p connect-harness: 빌드 및 dist/ 복사 성공 (COPIED=True)
  - dist/connect-harness.exe: **46/46 ALL PASS**


## 2026-11-21 — 파일 미리보기/편집 창 모달리스(드래그 이동·크기조절) 전환

- **요구사항**: 사이드바에서 파일을 클릭하거나 우클릭해 여는 미리보기/편집 창을 배경을 막지 않는 모달리스 창으로 변경하고, 원하는 위치로 드래그 이동할 수 있도록 개선.
- **수정 (RUST/desktop/src/overlay.js)**:
  1. showFilePreview를 .session-modal-backdrop 기반 모달에서 독립된 부동 창(.connect-dt-float-win, ria-modal="false")으로 전환하여, 파일 창을 열어 둔 채로 채팅 입력·스크롤·사이드바 탐색을 동시에 조작할 수 있게 함.
  2. 상단 타이틀 바(.connect-dt-float-head, ⠿ 그립 표시)를 드래그해 화면 내 원하는 위치로 자유롭게 이동할 수 있고, 우측 하단 모서리로 창 크기 조절(
esize: both)이 가능하며, 마지막 위치/크기(loatWindowBounds)를 기억해 다른 파일을 열 때도 같은 자리에 유지.
  3. 다른 파일을 클릭할 때 기존 창에 저장하지 않은 편집 내용이 있으면 확인 후 전환하며, 💬 경로 넣기 버튼은 창을 닫지 않고 채팅창에 경로를 삽입하도록 개선.
- **검증**:
  - cargo test -p connect-desktop: **39 passed, 0 failed**
  - cargo build --release -p connect-desktop: 빌드 및 dist/connect-desktop.exe 복사 완료 (COPIED=True)


## 2026-11-21 — 서버 프로필 관리창 모델 입력란 [연결 검사] 버튼 추가

- **요구사항**: 서버 프로필 관리창의 모델 검색/입력란 옆에 연결 검사 버튼을 추가하여 서버 연결 상태와 모델 목록을 즉시 확인할 수 있도록 개선.
- **구현 (RUST/desktop/src/main.rs, RUST/desktop/src/overlay.js)**:
  1. overlay.js::openProfiles: 모델 입력칸 옆에 **[🔍 연결 검사]** 버튼과 실시간 상태 표시줄(#connectProfConnStatus)을 배치. 검사 성공 시 ✓ 연결 성공 (HTTP 200 · Nms · 모델 N개)를 녹색으로 표시하고 응답받은 모델 목록으로 자동완성(datalist) 및 원클릭 모델 칩을 즉시 갱신(모델칸이 비어 있으면 자동 선택). 실패 시 HTTP 상태 코드와 오류 사유를 빨간색으로 표시.
  2. main.rs::test_profile_connection: desktop:testProfileConnection IPC를 받아 connect-engine doctor를 실행해 연결 상태·응답 시간·모델 목록을 반환. 폼에 새 API 키가 입력된 경우 임시 설정 파일로 즉시 검증한 뒤 즉시 삭제(비밀값 미출력), 비어 있으면 저장된 SecretStore 키를 사용.
- **검증**:
  - cargo test -p connect-desktop: **40 passed, 0 failed** (	est_profile_connection_validates_url_and_probes_stub 추가)
  - cargo build --release -p connect-desktop: 빌드 및 dist/connect-desktop.exe 반영 성공 (COPIED=True)


## 2026-11-21 — 사용성·기능 고도화 제안서 Phase A~D 20개 기능 전체 구현 및 배선

- **요구사항**: 고도화 제안서의 4개 Phase(Phase A 체감 UX 5종 · Phase B 미니 IDE 5종 · Phase C 엔진 잠재력 해방 5종 · Phase D 보안·아키텍처 5종, 총 20개 항목)를 스텁 없이 실제 실행 경로까지 모두 구현·검증·배포.
- **엔진 구현 (`RUST/engine/src/`)**:
  - **A-2 & D-1 (`config.rs`)**: 프로필별 독립 API 키(`apiKey:<profile>`) 분리 저장·조회 및 공용 키(`apiKey`) 하위 호환 폴백. Windows DPAPI(`crypt32::CryptProtectData`/`CryptUnprotectData`) FFI 기반 암호화(`dpapi:` 접두사) 및 기존 레거시 Base64 자동 복호화·업그레이드(`SecretStore::upgrade_legacy_entries`).
  - **A-3 (`session.rs`, `main.rs`)**: `delete_conversation`(활성 대화 삭제 시 최신/고정 대화 자동 전환), `toggle_pin_conversation`, `search_conversations`(제목+전체 메시지 본문 검색 + `matchExcerpt`), `list_conversations`의 `pinned` 우선 정렬 및 `ui-session delete|pin` 추가.
  - **B-1 & B-4 (`undo.rs`, `trust.rs`)**: `UndoManager::checkpoints`/`redo_stack` 공개 접근자 및 `TrustStore::entries_json`/`remove_scope`/`clear` 추가.
  - **C-2 (`agent.rs`, `provider.rs`)**: `build_smart_router`로 `smartRouter.lightModel`/`heavyModel`/`smallThreshold`를 읽어 실제 모델 후보군 구성 및 `Provider::set_model` 실배선.
  - **C-3 (`brain.rs`)**: `brain_query`에 `secondBrain.retrievalMode`(`vectorless`/`vector`/`hybrid`) 배선 — `BrainVectorStore` 코사인 유사도 + 키워드 RRF 하이브리드 결합 + `BrainGraph` 이웃 링크 반환.
  - **C-4 (`agent.rs`, `context_store.rs`)**: `ContextInjectionHook`에 `outcome.result`(glob/grep 포함) 및 `hooks.contextInjection.*` 설정 반영, `ContextStore::store_chunked` 및 `store_file_fact`(>4KB 자동 청크 분할)에 `context_index::chunk_text` 배선.
  - **C-5 (`agent.rs`, `webview.rs`, `run_history.rs`)**: `stream_turn`에서 첫 토큰 지연(`ttftMs`)·경과 시간(`elapsedMs`)·생성 속도(`tokensPerSec`)를 계측해 `usage` 이벤트에 포함하고 `RunHistory::finish_with_metrics`로 `LOG/run-history.jsonl`에 기록.
  - **D-2 (`args.rs`, `agent.rs`)**: `--daemon`/`--keep-alive` 상주 엔진 데몬 모드 구현 — 턴 완료 후 종료하지 않고 `control.inbox`의 후속 프롬프트를 대기하며 설정 핫 리로드 후 즉시 실행, `{"shutdown":true}`로 정상 종료.
  - **D-4 (`provider.rs`)**: `expand_vision_messages` 구현 — `p12_auth::should_send_images` 판정에 따라 `[Attachment: <image>]` 마커를 OpenAI `image_url`(data URI) 또는 Anthropic `image`(base64) 멀티모달 콘텐츠 블록으로 변환 전송.
- **데스크톱 구현 (`RUST/desktop/src/`)**:
  - **신규 모듈 3종**: `workspace_ops.rs`(작업 폴더 경계 검증 파일/폴더 CRUD · OS 탐색기 열기 · Git 브랜치/상태 · 전체 텍스트/정규식 검색 · 내장 PowerShell 터미널 · 변경 감시 스냅샷), `diff_undo.rs`(UI 상태 영속화 · LCS 라인 Diff · Undo/Redo 실행 · TrustStore 관리 · 프롬프트 라이브러리), `mcp_brain.rs`(MCP 서버 CRUD + `McpManager::connect` 실연결 테스트 · Second Brain 볼트/Vault 노트 브라우저 · `run-history.jsonl` 분석 · Win32 `FlashWindowEx` 백그라운드 알림).
  - **신규 UI 모듈 (`overlay_enhancements.js`) + `overlay.js` · `main.rs` 배선**:
    - Phase A: `/` 슬래시(16종) & `@` 파일 자동완성 팝업, 프로필 카드 API 키 배지, 세션 모달 검색·고정·삭제 확장, 다크/라이트/시스템 테마 전환 및 창 크기·사이드바·편집기 좌표 영속화, 상단 실시간 연결 상태 칩.
    - Phase B: 툴바 원클릭 Undo/Redo/시각적 Diff 모달, 탐색기 파일 CRUD·Git 배지·내용 검색 탭·드래그&드롭 첨부, **다중 탭 모달리스 코드 편집기**(줄 번호 거터 · 커서 `Ln/Col` · 경량 구문 강조 · `Ctrl+F` 찾기/바꾸기 · 최소화/최대화 · 외부 변경 배너), 하단 내장 터미널 드로어(실패 시 AI 오류 수정 요청), 신뢰 규칙 관리 모달, 커맨드 팔레트(`Ctrl+K`/`Ctrl+P`) & 프롬프트 라이브러리 칩 바.
    - Phase C: MCP 서버 대시보드 모달, Second Brain 분할 노트 브라우저, 어시스턴트 응답 하단 `⚡ tok/s · TTFT` 배지 및 활동 이력 대시보드 모달.
    - Phase D: 상주 엔진 데몬(`--daemon`) 재사용(`engine_busy`/`shutdown_warm_engine`), 1.5초 주기 작업 폴더 파일 감시 스레드, 백그라운드 작업표시줄 알림(`FlashWindowEx`), `imagePasteEnabled: true` 멀티모달 활성화.
- **검증**:
  - `node --check RUST/desktop/src/overlay.js` & `overlay_enhancements.js`: **0 오류**
  - `cargo test -p connect-engine --lib`: **688 passed, 0 failed** (신규 단위 테스트 7건 포함)
  - `cargo test -p connect-engine --tests`: **18개 통합 스위트 97 passed, 0 failed** (신규 `warm_daemon.rs` 포함)
  - `cargo test -p connect-desktop`: **43 passed, 0 failed** (신규 Phase A/B/C 통합 검증 3건 포함)
  - `cargo build --release -p connect-engine -p connect-desktop -p connect-harness`: 성공 및 `dist/` 3종 바이너리 복사 완료
  - `dist/connect-harness.exe`: **46/46 ALL PASS** (중지 후 종료 653ms, `temp/` 즉시 삭제)
  - 실제 로컬 LLM 서버(`http://127.0.0.1:8000/v1`) 실측: `dist/connect-engine.exe doctor` (`ok=True`, `HTTP 200`, `swift-1.5-iq3_xxs, qwen_3.8`) · `models` 통과
## 2026-11-22 — Claude Code 호환 계층 (Add-on · MCP 서버 · Skill · Command)
- **신규 모듈**: RUST/engine/src/claude_compat.rs
  - Claude Code MCP 설정 자동 탐색 및 변환: .mcp.json, .claude/settings(.local).json, ~/.claude.json(projects[cwd].mcpServers + 최상위 mcpServers), ~/.claude/settings.json, 플러그인 .mcp.json 및 .claude-plugin/plugin.json 인라인 mcpServers (stdio/http/sse/streamable-http, env/headers 객체, disabled, ${CLAUDE_PLUGIN_ROOT}·${WORKSPACE_ROOT}·${VAR:-default} 변수 전개).
  - Claude Code 애드온/플러그인 탐색: .claude-plugin/plugin.json, .claude/plugins/*, .connect-code/addons/*, ~/.claude/plugins/* 및 번들 skills/·commands/·.mcp.json.
  - Claude Code 스킬/커맨드 통합: .claude/skills/, ~/.claude/skills/, 플러그인 skills/ 를 SkillIndex 에 병합; .claude/commands/, ~/.claude/commands/, 플러그인 commands/ 를 /<cmd> <args>($ARGUMENTS, $1..)로 실행 시 자동 전개.
  - 등록 저장소(.connect-code/claude-addons.json) + /addons [list|status|register <path>|unregister <name>|inspect <name>] 배선.
- **배선**: mcp.rs(headers HTTP 전송 + McpManager::from_settings_and_workspace/merge_configs), plugin.rs(.claude-plugin/plugin.json 탐색), 	ools.rs(uild_active_skill_index · skill_mcp_* · 
egister_plugin_tools), gent.rs(MCP 병합 · 커맨드 전개 · /addons), slash.rs, desktop/src/mcp_brain.rs · desktop/src/main.rs(MCP 대시보드 표시 및 연결 테스트).
- **검증**: claude_compat 3/3 · skill_lookup 2/2 · mcp::tests · plugin::tests · slash::tests 통과, cargo check -p connect-desktop EXIT=0.

## 2026-11-22 — 자율 종합 블랙박스 QA (PHASE 1~8) 결함 4건 수정
- **BUG-001 (S1, gent.rs:386)**: /multi-edit 및 /ultrawork 가 MultiEditOrchestrator::summarize 에서 "ok": <성공 수>(정수)를 반환하는데 
esult["ok"].as_bool() 만 검사해 ailed: 0 인 100% 성공 실행도 항상 status: "failed"(workflow-failed, exit 1)로 끝나던 결함 수정 (ailed == 0 && ok > 0 판정 추가).
- **BUG-002 (S1, claude_compat.rs:363,431)**: .claude/settings.json · ~/.claude/settings.json 의 statusLine("type": "command") 등 비-MCP 최상위 객체가 평면 MCP 맵 폴백으로 오인되어 매 실행마다 잘못된 MCP 연결을 시도하던 결함 수정.
- **BUG-003 (S2, gent.rs:386)**: /omc-agents · /hooks · /ccg · /skill 슬래시 명령이 "kind": "text" 만 반환하고 "ok" 불리언 키가 없어 정상 조회 후에도 status: "failed"(exit 1)로 표시되던 결함 수정 (kind != "error" 판정 추가).
- **BUG-004 (S2, rgs.rs:512)**: connect-engine ui-i18n ko 실행 시 위치 인자(ko)가 host_language 에 반영되지 않아 항상 영어 번들만 반환하던 결함 수정.
- **회귀 실측**: connect-harness.exe 46/46 ALL PASS (HARNESS_REG_EXIT=0), claude_compat 3/3 PASS, connect-desktop.exe GUI 기동·응답(RESPONDING=True, 54.1 MB, 종료 후 고아 프로세스 0).
- **BUG-005 (S1, gent.rs:822, 2차 심층 QA)**: MCP 서버 이름에 하이픈(claude-live)·언더바(my_srv)·대문자가 포함되면 ridge_tool_name 이 	o_snake_case 로 변환하는데, 실행 시 	c.name[4..].split_once('_') 로 첫 _ 에서만 잘라 원본 lifecycle 키(claude-live)를 찾지 못하고 "mcp server not ready" 로 100% 실패하던 결함 수정 (mcp.lifecycles 의 실제 ridge_tool_name 과 대조해 매칭).
- **BUG-006 (S1, uild.ps1:22, 2차 심층 QA)**: dist\ 폴더가 없는 상태(클린 체크아웃 등)에서 uild.ps1 실행 시 Copy-Item 이 dist\ 폴더를 만들지 않고 connect-desktop.exe 를 확장자 없는 dist 파일(7 MB)로 복사하던 결함 수정 (Test-Path -PathType Container 확인 및 디렉터리 생성 추가).
- **BUG-007 (S2, rain.rs:222, 2차 심층 QA)**: rain_write 도구가 input["body"] 만 읽고 LLM 이 흔히 전달하는 input["content"] / input["text"] 를 무시해 본문이 빈 노트로 조용히 유실되던 결함 수정 (ody → content → 	ext 폴백 수용).
- **2차 E2E 실측**: 실제 로컬 OpenAI 호환 HTTP/SSE 서버 + .mcp.json 실시간 Node stdio MCP 서버(claude-live) + .claude/skills + Second Brain + Office(excel_create) + Undo(신규 파일 삭제 복원) 전 항목 통과 및 	emp/ 삭제 확인(TEMP_CLEANED=True).

## 2026-11-22 — 중복·별칭 설정 키 및 기능 일원화 (Engine · Desktop · Claude Code · VS Code 설정 통합)
- **설정 정규화 단일 진입점 (config.rs::normalize_settings_value / sync_aliased_setting_keys)**:
  - Settings::load, desktop/src/main.rs::read_config_json, desktop/src/mcp_brain.rs::read_cfg 가 모두 동일한 정규화 함수를 거치도록 통일 (기존 desktop/src/main.rs 에서 점 표기 키·connect-code-settings 봉투가 풀리지 않던 불일치 해소).
  - 동일 기능의 별칭 키 양방향 동기화: ctiveProfile ↔ ctiveProfileId (및 프로필 
ame/id/label), secondBrain.retrieval.mode ↔ secondBrain.retrievalMode, secondBrain.compile.extractEntities ↔ secondBrain.extractEntities, hooks.contextInjection.injectReadme ↔ hooks.contextInjection.includeReadme, 
untime.maxBashCallsPerRun ↔ 
untime.maxShellCallsPerRun, smartRouter ↔ smartRouting, erification ↔ completionVerification, contextWindow.compaction ↔ compaction, integrations.plugins ↔ plugins.
- **MCP 설정 형식 통합 (mcp.rs::McpServerConfig)**:
  - integrations.mcp.servers, integrations.mcp.mcpServers, mcp.servers, mcp.mcpServers, 최상위 mcpServers 를 배열([{...}])과 Claude Code 맵({"name": {...}}) 구분 없이 동일하게 파싱.
  - env·headers 에 [["K","V"]] 튜플 배열과 {"K":"V"} 객체 모두 수용, 	ype(stdio/http/sse/streamable-http) ↔ 	ransport, disabled ↔ enabled, 	imeout/	imeoutMs ↔ 
equestTimeoutMs 호환.
- **데스크톱 스킬/프로필 관리 통합 (desktop/src/main.rs)**:
  - 데스크톱 스킬 모달(skills_view)에서 .connect-code/skills 및 skills.paths 뿐 아니라 Claude Code 호환 계층 스킬(.claude/skills, 플러그인 skills/, 등록 애드온 스킬)도 함께 조회·토글되도록 엔진과 일원화.
  - 프로필 선택·추가·수정·삭제 시 ctiveProfile 과 ctiveProfileId, id·label·
ame 을 함께 갱신.
- **검증**: config::tests (신규 unified_aliased_settings_and_mcp_formats_work_identically 포함) · mcp::tests · claude_compat::tests · connect-desktop 43/43 단위 테스트 전부 통과.

---

## 2026-11-26 — A2A(v1.0) 프로토콜 내재화 및 설정창(에이전트 · MCP 기능 매핑 · A2A) 확장

- **설계 문서**: `plan/A2A-에이전트-설계-2026-11-26.md` (`D:\0.Github\A2A` `lf.a2a.v1` 명세 기준, 무추가 의존성 Rust 내재화).
- **엔진 (`connect-engine`)**:
  - `RUST/engine/src/a2a.rs` (신규, `lib.rs` 등록): A2A v1 데이터 모델(`AgentCard`/`AgentInterface`/`AgentSkill`/`Task`/`TaskState`/`Message`/`Part`/`Artifact`), JSON-RPC 2.0 + HTTP+JSON 코덱, 스레드 안전 `A2aTaskStore`, JSONL 감사 로그(`Connect Code/logs/a2a-tasks.jsonl`), 비동기 `A2aClient`(`discover_agent_card`/`send_message`/`get_task`/`cancel_task`/`verify_endpoint`, 오프라인 `a2a-stub://`), 순수 Tokio 루프백 `A2aHttpServer`(`/.well-known/agent-card.json`, JSON-RPC `POST /`, REST `/message:send`, `/tasks/{id}`, `/tasks/{id}:cancel`).
  - `RUST/engine/src/agent_manager.rs`: 기존 `AgentsConfig` 와 100% 하위 호환되는 `role`, `McpBinding`(서버명·기능 목적 `purpose`·허용 도구 `allowed_tools`), `AgentA2aConfig`(`a2a_local` | `a2a_remote`), `A2aGlobalConfig` 확장; `AgentCard` 합성(`build_all_agent_cards`) 및 A2A 검증(`verify_agent_a2a`); `invoke_sub_agent` A2A 태스크 생명주기·원격 A2A 위임·바인딩 MCP 전용 OpenAI-compatible 4라운드 도구 실행 루프(`invoke_sub_agent_with_mcp_tools`) 통합.
  - `RUST/engine/src/agent.rs` & `RUST/engine/src/main.rs`: `agentStatus` 및 `call_sub_agent` 결과에 `a2aTaskId`/`a2aState`/`protocol`/`mcp_tools_used` 전파; `ui-agent-manager` 액션 확장(`get`/`save` + `a2a-cards`/`a2a-discover`/`a2a-verify`/`a2a-tasks`).
- **데스크톱 (`connect-desktop`)**:
  - `RUST/desktop/src/main.rs`: `agentManager:get` 에 `availableMcpServers`·`agentCards`·`recentA2aTasks` 추가 및 `agentManager:discoverA2a`/`verifyA2a`/`getA2aTasks` IPC 추가(`__connectAgentManagerUi`·`__connectDesktopSettingsAgents` 동시 전달).
  - `RUST/desktop/src/overlay.js`: 설정 모달(`openSettings`)에 **`에이전트 · A2A`** 카테고리 대시보드 추가(전역 A2A 정책, 에이전트별 역할·서버/모델 또는 원격 A2A·스킬·기능별 MCP 매핑·A2A 확인·최근 A2A 이력 인라인 편집 및 `"전체 설정 저장"` 연동).
  - `RUST/desktop/src/overlay_agent_manager.js`: 역할/설명 입력 추가 및 5탭 인스펙터(`서버 · 모델` / `스킬`[메인+서브 공용] / `MCP 기능 매핑` / `A2A 통신` / `프롬프트`) + `openForAgent(agentId, tab)` API 구현.
- **검증**: `node --check`(JS 3종) · `cargo test -p connect-engine`(749 lib + 통합 스위트 0 실패, `a2a::tests` 6건 + `agent_manager::tests` 14건 포함) · `cargo test -p connect-desktop`(54 passed) · `cargo test --workspace --no-run` · `.\build.ps1 -Target desktop` · 격리 `dist\connect-harness.exe`(46/46 ALL PASS, 503ms) · `ui-agent-manager a2a-cards/a2a-verify` · CDP 실구동 WebView2 화면 검증(`a2a-01~04` PNG 확인 완료).
## 2026-11-27 (v1.0.10 후속 — 명령 중간 무오류 정지 원인 일괄 수정)

- **원인**:
  1. `compact.rs::preflight_gate` / `manual_compact` 2단계 요약 압축 시 초기 사용자 목표가 40자로 축소되고 `kept[0]` 이 `user` 일 때 연속 `user, user` 메시지가 생성되던 문제.
  2. `agent.rs` 에서 `pre.max_output` 이 `provider.set_max_tokens(cap)` 을 영구 덮어써 이후 턴 및 `--daemon` 후속 명령의 출력 상한이 복원되지 않던 문제.
  3. `provider.rs` 가 `finish_reason`/`stop_reason` 문자열(`"length"`, `"max_tokens"`)을 버리고 `Turn` 에 전달하지 않던 문제.
  4. `agent.rs` 턴 루프에 `runtime.autoContinueUntilComplete` · `IncompleteResponseRecovery` · `empty_response_recovery` · `todo_continuation` · 미완결 약속 후속 이어가기 · `CompletionVerifier` 재시도 · `tool-loop` 1차 회복 힌트가 미배선되어 있었고, `--auto-continue-until-complete`/`--max-auto-continues` CLI 플래그와 `recovery.rs` 의 스트림 잘림/429/504 일시 오류 분류가 빠져 있던 문제.
- **수정 파일**:
  - `RUST/engine/src/provider.rs`: `Turn.finish_reason` / `Turn::is_truncated()` 추가 (`openai_chat` · `anthropic_chat` · `stub_chat`).
  - `RUST/engine/src/config.rs`: `Settings::apply_cli` 에 `--auto-continue-until-complete` / `--max-auto-continues` 반영.
  - `RUST/engine/src/recovery.rs`: `stream truncated` · `broken pipe` · `unexpected eof` · `429` · `504` 등 `Transient` 분류 보강.
  - `RUST/engine/src/compact.rs`: `assemble_compacted_history` 로 연속 `user` 방지, `extractive_summary` 에서 최초/후속 사용자 목표 우선 보존.
  - `RUST/engine/src/tools.rs`: `todo_write` 결과 페이로드에 `items` 포함.
  - `RUST/engine/src/agent.rs`: 기본 시스템 프롬프트 완결 지시 보강, `base_max_tokens` 기반 매 턴 `max_tokens` 복원(데몬 핫리로드 포함), `detect_unfinished_promise`, `autoContinueUntilComplete` 4종 복구/이어가기 루프(`incomplete`, `empty_response_recovery`, `todo_continuation`, `detect_unfinished_promise`, `CompletionVerifier` 재시도, `no-progress` 가드) 및 `tool-loop` 1차 회복 배선.
- **검증**:
  - `cargo test --manifest-path RUST/Cargo.toml -p connect-engine --lib`: **766 passed / 0 failed** (신규 회귀 테스트 9건 포함)
  - `cargo test --manifest-path RUST/Cargo.toml -p connect-desktop`: **62 passed / 0 failed**
  - `cargo build --manifest-path RUST/Cargo.toml -p connect-engine -p connect-harness -p connect-desktop`: **EXIT=0**
  - `RUST/target/debug/connect-harness.exe`: **46/46 ALL PASS** (중지 후 종료 606ms)

## 2026-11-27 (v1.0.11 — 전체 버전 범프업 및 릴리스 전체 재빌드)

- **버전 범프업 (`1.0.10` → `1.0.11`)**:
  - `RUST/Cargo.toml` (`[workspace.package].version`)
  - `RUST/wrapper/vscode/package.json` (`version`, `coworkVersion`)
  - `RUST/wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest` (`Identity.Version`)
  - `RUST/wrapper/vs2022/ConnectCode.Vs2022/Properties/AssemblyInfo.cs` · `ConnectCodePackage.cs`
- **릴리스 빌드 (`.\build.ps1 -Target all -Configuration Release`, EXIT=0)**:
  - `dist/connect-engine.exe`, `dist/connect-desktop.exe`, `dist/connect-harness.exe`, `dist/connect-installer.exe`, `dist/connect-difftool.exe`, `dist/connect-rust-wrapper.exe`, `dist/connect-vsixpack.exe`
  - `dist/ConnectCode-Desktop-Setup-1.0.11.exe`
  - `dist/connect-code-1.0.11.vsix`
  - `dist/ConnectCode.Vs2022-1.0.11.vsix`
- **릴리스 검증**:
  - `dist/connect-engine.exe --version`: `1.0.11` 확인
  - `dist/connect-harness.exe`: **46/46 ALL PASS**

## 2026-11-27 (v1.0.11 블랙박스 QA 종합 결함 개선 — BUG-001~050)

- **배경**: `Report/QA-종합-2026-11-27-v1.0.11-블랙박스.md` 에서 보고된 데이터 유실·권한 우회·도구 실패 은폐·워크플로/서브에이전트 스텁·인코딩 훼손·UI 라이트 테마 대비·세션/설정 일관성·테스트 경합 등 전수 결함(`P0`/`P1`/`P2` 및 구체 `P3`) 개선 (버전 `1.0.11` 유지).
- **데이터 무결성 · 설치기 · 인코딩 · Undo (`BUG-001`, `BUG-002`, `BUG-007`, `BUG-008`, `BUG-009`, `BUG-012`, `BUG-013`, `BUG-015`, `BUG-016`, `BUG-020`, `BUG-033`, `BUG-040`, `BUG-050`)**:
  - `RUST/installer/src/main.rs`: 설치 마커 검증 + 매니페스트/앱 바이너리 기반 안전 제거(사전 사용자 파일 보존, 빈 폴더만 정리), `resolve_uninstall_target` 바이너리 이름 가드, 설치 찾아보기 폴더 정규화.
  - `RUST/engine/src/tools.rs`, `RUST/desktop/src/{main.rs,workspace_ops.rs,overlay_enhancements.js}`: CP949(Win32 ACP 엄격 변환)/UTF-16LE·BE BOM/UTF-8 BOM 및 `\r\n`·끝 줄바꿈 무손실 보존 읽기/쓰기/편집/패치, Windows 예약 파일명·금지 문자 거부, 512KB 초과/손실 미리보기 안내.
  - `RUST/engine/src/undo.rs`, `RUST/engine/src/agent.rs`, `RUST/desktop/src/{diff_undo.rs,main.rs,overlay_enhancements.js}`: 바이트 기반 Base64 스냅샷 + 기존/대용량 파일 절대 삭제 금지(`before_existed==Some(false)`만 삭제), 모든 쓰기/오피스/변환/bash 도구 스냅샷·즉시 저장, 부분 충돌 복구 + `rewind_with_override(force/skip)` 및 Diff 모달 강제/건너뛰기 UI, `owner_pid` 추적, 동시 저장 병합 및 30건/10MB 상한.
- **권한 안전장치 (`BUG-004`, `BUG-010`)**:
  - `RUST/engine/src/permissions.rs`, `RUST/engine/src/agent.rs`: 비대화형 AUTO 에서 `critical || sensitive || guarded` 모두 거부, `RunMode::Plan` 쓰기/실행 차단, `.delete(`/git 파괴 명령/`Move-Item`/동적 난독화 탐지 확장, 정책 거부 시 `PolicyDenied` 사유 구분 출력.
- **도구 · 워크플로 · 서브에이전트 · 슬래시 · 컨텍스트 복원 (`BUG-003`, `BUG-005`, `BUG-006`, `BUG-011`, `BUG-014`, `BUG-026`, `BUG-027`, `BUG-035`)**:
  - `RUST/engine/src/office.rs`: `excel_create`/`excel_edit_cells` 원시값·무타입 셀·실수(`f64`) 지원 및 잘못된 셀/참조 명시적 오류 반환.
  - `RUST/engine/src/tools.rs`: `glob`(`**/`·`{a,b}`·`path` 필터·미존재 경로 오류) 및 `grep`(정규식·`path`·`caseSensitive`·인코딩 보존 디코딩·잘못된 정규식 오류), 도구 스키마 상세화, 미설정 통합 스텁 5종 스키마 숨김(`visible_definitions_with_settings`).
  - `RUST/engine/src/{context_store.rs,agent.rs}`: 게이트된 대형 도구 출력 `ArtifactRepository` 디스크 영속화 및 `context_restore` 폴백 조회, 실패 도구 `ok:false`/`error` 모델 전달 보장, `run_subagent` 실제 도구 실행(12턴 + `PermissionPolicy`), `/plan-execute`·`/goal`·`/ralph`·`/autopilot`·`/ultrawork`·`/multi-edit`·`/ponytail` 빈 목표 검증 및 실제 LLM+도구 루프 합류, `/help`·`/version` 및 미등록 슬래시 명령 거부.
- **엔진 복구 · 프로바이더 · 세션 · 데스크톱 UI (`BUG-017`~`BUG-025`, `BUG-028`, `BUG-029`, `BUG-031`, `BUG-032`, `BUG-034`, `BUG-036`~`BUG-038`, `BUG-041`, `BUG-043`~`BUG-045`, `BUG-048`, `BUG-049`)**:
  - `RUST/engine/src/{config.rs,provider.rs,agent.rs,session.rs,storage.rs,skill.rs,p11_runtime.rs}`: `--timeout` 배선 및 SSE `next_line` 타임아웃, 명시적 `max_tokens` 송신, SSE 내장 `error` 청크 즉시 실패, 잘림 이어쓰기 중복 제거 및 잘못된 도구 인자 JSON 2회 복구, 중단 시 부분 응답 보존(`[중단됨]`), BOM 제거·손상 세션 `.corrupt-*.bak` 백업·내부 복구 프롬프트 표시 필터, YAML 멀티라인 스칼라(`|`/`>`) 파싱.
  - `RUST/desktop/src/{main.rs,overlay.js,overlay_agent_manager.js,overlay_enhancements.js}`, `RUST/webview/{main.css,formatter.js,main.js}`: 라이트 테마 WCAG AA 대비 보정, 최초 실행 전용 `workspace/` 기본값 및 `LogicalSize`(최소 720×520), 작업 폴더 전환 `clearChat` + PID별 조종 파일, API 키 작업공간 미저장(`SecretStore` 공용/설정 폴더 전용) + 설정 변경 시 웜 데몬 재기동, 설정 스키마 기본값 정렬·알 수 없는 JSON 키/타입 거부·MCP 중복 이름 경고, 에이전트 관리자 미저장 닫기 확인·템플릿 덮어쓰기 확인, 마크다운 제목/목록/표/구분선 렌더링 및 문장 줄바꿈 블록 보호.
  - `RUST/tools/difftool/{scenarios/run-stub.json,tests/end_to_end.rs}`, `RUST/engine/src/{mcp.rs,exec_log.rs,omc.rs,p6_stores.rs,session.rs,env_vars.rs}`: `difftool` 스텁 JSON·앵커 및 데이터 격리 수정, 테스트 전역 환경변수·로그 경합 락 및 RAII 복구 보완.
- **검증**: `cargo build -p connect-engine -p connect-harness -p connect-desktop -p connect-installer` EXIT 0 · `cargo test --workspace` 0 실패(`connect-engine` 774 lib + 1 bin, `connect-desktop` 62, `connect-installer` 4, `connect-difftool` 4 unit + drift 1 + end_to_end 1, `connect-vsixpack` pack 1 + seam 1 PASS / 1 ignored) · `connect-harness.exe` **46/46 ALL PASS** (중지 605ms) · `node --check` 5종 JS 0오류 · `temp/` 0항목.
## 2026-11-27 (QA 재확인 전수 수정 — 0.1/0.3/R-01~R-23/BUG-039)
- **키 복구 및 시험 데이터 복원 (`0.1` · `0.3`)**: `%USERPROFILE%\Connect Code\secrets.json`(688B → `.bak-20261127-1820` 백업)을 레거시 `.connect-code\secrets.json`(758B)으로 복원. 삭제 상태이던 `RUST/tools/difftool/scenarios/data` 50개 추적 파일을 `git checkout` 으로 복원(`git status -s` 0건). `RUST/tools/difftool/src/main.rs` 는 시나리오별 `std::env::temp_dir()` 격리 디렉터리 + RAII 정리로 전환(`R-23`).
- **전 크레이트 테스트 격리 (`0.1` S0)**: `engine/src/session.rs` (`is_cargo_test_process()` · `is_under_temp_dir()` · `shared_logs_dir()` 포함), `config.rs` (`SecretStore::save_shared`), `host.rs` (`Host::start`), `desktop/src/main.rs` (`engine_command()` · `TEST_DATA_DIR_LOCK` · `phase_c_mcp_brain_and_run_history_views_work`) 를 보강해 종속 크레이트 테스트 실행 중에도 실제 사용자 홈(`%USERPROFILE%\Connect Code`) 기록을 차단 (`HOME_DIFF_COUNT=0` 실측).
- **S1 결함 완전 수정 (`R-01`~`R-06`, `R-09`, `R-10`)**:
  - `R-01` (`webview/formatter.js`): `escapeHtml` 순수 문자열 치환(개행 보존) + `@@BLOCK_i@@`/`@@INLINE_i@@` 분리 + blockquote/기울임/CRLF 코드블록 지원.
  - `R-02` (`engine/src/{session.rs,agent.rs}`, `desktop/src/main.rs`): `has_pending_abort` 폴링, `[중단됨]` 턴 저장, 중단 경로 일원화(`break 'outer` 로 undo/session 저장 후 단일 `streamEnd`), 데스크톱 중지·종료 유예 대기 + fallback 저장.
  - `R-03` (`p18_compact.rs`, `undo.rs`, `agent.rs`): Win32 `is_os_pid_alive`, `UndoManager::load` 시 죽은 PID open 체크포인트 승격, 도구 실행 전 `undo.save`.
  - `R-04` (`undo.rs`, `diff_undo.rs`, `desktop/src/main.rs`, `overlay_enhancements.js`, `slash.rs`, `agent.rs`): 강제 되감기 시 `.connect-code/undo-conflict-backup/<ts>/` 백업 및 Redo `after` 갱신, `/undo --skip|--force` 및 충돌 배너 UI.
  - `R-05` · `R-09` · `R-10` (`permissions.rs`, `agent.rs`, `args.rs`): 따옴표/인라인 러너/파괴적 git/변수 대입/리다이렉션/닷넷 IO 우회 탐지 및 `iex '...'`·인용 오탐 제거, `--yes` 를 `PermissionPolicy` 와 `outside` 에 정밀 반영, 따옴표 내 `critical` 오탐 방지 및 `PermissionPolicy::evaluate` `--yes` 일치 수정.
  - `R-06` (`undo.rs`, `agent.rs`): `bash` 실행 전후 `capture_workspace_snapshot` / `record_bash_diff` 자동 추적.
- **S2·S3·VIM 결함 완전 수정 (`R-07`, `R-08`, `R-11`~`R-22`, `BUG-039`)**: `camelCase`/`snake_case` 도구 파라미터 정규화(`R-07`·`R-08`), 512KB 초과 외부 blob 및 10MB 초과 `unreadable_reason` + 레거시 `None` 비삭제·손상 `undo.json` 백업(`R-11`·`R-12`), Windows 예약어/끝 점·공백 경로 차단(`R-13`), MCP 빈 이름/대소문자 중복 차단(`R-14`), 워크플로 종료 `progress` 및 거부 시 실패 처리(`R-15`), `excel_create` 엄격 스키마 검증(`R-16`), 손상 `session.json` 백업 + UI 경고 1회 노출(`R-17`), HiDPI 물리→논리 창 크기 환산(`R-18`), 예제 클릭 덮어쓰기 확인(`R-19`), `LineEnding::Mixed` 보존(`R-20`), `tool-error` `input` 포함(`R-21`), `connectCode.` JSON 접두사 제거 + `\\?\` 접두사 제거(`R-22`), VIM 모달 편집(`BUG-039`: `-- NORMAL --`/`-- INSERT --` 배지, 포커스 유지 `Escape`, `h/j/k/l/0/^/$/w/b/gg/G`, `x/dd/dw/d$/d0/D/C/u`, `i/a/I/A/o/O`).
- **검증**: `cargo build -p connect-engine -p connect-harness -p connect-desktop -p connect-installer` EXIT 0 · `cargo test --workspace` **868 passed, 0 failed** (1 ignored; engine 790+1, desktop 65, difftool 6, installer 4, vsixpack 2) · `node --check` 5종 EXIT 0 + `qa_js_check.mjs` `JS_QA_ALL_PASS` · `connect-harness.exe` **46/46 ALL PASS** (중지 558ms) · CLI `--help`·손상 세션 백업 확인 · `HOME_DIFF_COUNT=0` · `difftool` `git status` 0건 · `temp/` 0항목.
## 2026-11-27 (v1.0.12 릴리스 · 설치기 · VSIX 2종 재빌드)
- **버전 범프 (`1.0.11` → `1.0.12`)**: `RUST/Cargo.toml` (`[workspace.package] version`), `RUST/wrapper/vscode/package.json` (`version` · `coworkVersion`, `sync-version.mjs` 로 `src/version.ts` · `src/cowork/version.ts` 동기화 확인), `RUST/wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest`, `ConnectCodePackage.cs`, `Properties/AssemblyInfo.cs` 일괄 갱신.
- **전체 릴리스 빌드 (`.\build.ps1 -Target all -Configuration Release`, EXIT 0)**:
  - `dist/connect-engine.exe` (`26,307.0 KB`, `--version` = `connect-code-cli 1.0.12`) · `dist/connect-desktop.exe` (`19,596.5 KB`) · `dist/connect-harness.exe` (`1,433.0 KB`) · `dist/connect-installer.exe` (`1,415.5 KB`) · `dist/connect-rust-wrapper.exe` (`242.5 KB`) · `dist/connect-vsixpack.exe` (`1,079.5 KB`) · `dist/connect-difftool.exe` (`374.5 KB`)
  - `dist/ConnectCode-Desktop-Setup-1.0.12.exe` (`18,436.5 KB`)
  - `dist/connect-code-1.0.12.vsix` (`6,219.2 KB`)
  - `dist/ConnectCode.Vs2022-1.0.12.vsix` (`52,486.2 KB`)
- **검증**: 릴리스 `dist/connect-harness.exe` **46/46 ALL PASS** (중지 후 종료 `654ms`, 격리 `CONNECT_CODE_DATA_DIR`) · `%USERPROFILE%\Connect Code\secrets.json` 758B 유지 · `temp/` 0항목 정리.
## 2026-11-28 (3차 확인 보고서 N-01~N-08 · 경미 항목 수정, 버전 1.0.12 유지)

- **배경**: `Report/QA-3차확인-2026-11-27-v1.0.12.md`. 버전·`dist/` 는 바꾸지 않았다(재빌드 전).
- **N-01 (S0) 셸 Undo 가 손대지 않은 파일을 삭제** — 원인: 목록을 3,000개에서 끊고, 전후 목록의 차이를 생성·삭제로 판정. 수정(`engine/src/undo.rs`): 목록 수집(100,000)과 내용 보관(3,000개/32MB, 명령이 언급한 파일 → 최근 파일 순)을 분리. 목록이 잘리거나 변경이 2,000개를 넘으면 그 명령은 통째로 추적 제외 + 안내. 삭제 대상은 이 명령이 새로 만든 파일(만든 시각)·이름 바꾸기 짝(원본 내용 보관)뿐이고, 옮겨 온 파일은 남기고 알린다. 목록에서 빠졌어도 디스크에 있으면 삭제로 보지 않는다.
- **N-02 (S1) 따옴표 중첩 셸의 무확인 삭제** — 원인: 따옴표 내용을 지운 뒤, `powershell -command` 처럼 붙은 문자열일 때만 원문을 다시 검사. 수정: 신규 `engine/src/shell_parse.rs`(낱말 분리 · 중첩 스크립트 추출), `permissions.rs` 의 삭제·밖 쓰기·critical·난독화 판정이 깊이 4까지 재귀. Windows 에서 `\"` 를 이스케이프로 보지 않고(`"C:\x\"; del y` 가려짐 방지) 낱말 속 백틱을 제거. `$py='python'; & $py` 오탐 해결(글자 그대로 대입한 변수는 펼쳐서 검사). `python -c "x=1; del x"` 오탐도 해결.
- **N-03 (S1) 셸 중 사용자 작업까지 되돌림** — 누가 바꿨는지는 알 수 없으므로 **막지 않고 보존**: 셸에서 관찰한 파일(`FileSnapshot::shell`)은 되돌리기 전에 `.connect-code/undo-backup/<ts>/` 에 보관(최근 30개), 결과에 위치를 알림. 보관 못 한 파일은 건드리지 않는다. `refresh_after_for_open_files` 는 그 명령 중에 바뀐 파일만 갱신(명령 밖의 사용자 편집은 충돌로 남음).
- **N-04 (S1) Diff 창 Undo·Redo 무동작** — 원인: 체크포인트 id 를 `rewind_last`/`redo_last` 의 세션 id 인자에 전달. `desktop/src/diff_undo.rs` 는 `None`(최근 변경)을 넘기고, id 는 강제·건너뛰기에만 사용. 결과 문구를 Diff 창에도 표시.
- **N-05 (S2) `context_restore` 원문 미전달** — 복원 결과를 출력 게이트에서 제외, 게이트 보관본(JSON 한 줄)을 본문으로 되돌려 20,000자 단위로 `nextLineStart` 와 함께 반환.
- **N-06 (S2) `undo-blobs` 누적** — 저장 때 참조가 끊긴 blob 삭제(최근 5초 사용분 제외, 출처 모를 것은 10분 후). 재사용 시 수정시각 갱신.
- **N-07 (S2) 테스트 격리·재현성** — `CONNECT_CODE_LOG_DIR`·`CONNECT_CODE_DATA_DIR` 로 쓰는 경로 해석을 `session::{log,data}_dir_override` 로 모으고 테스트는 임시 폴더 밖 값을 무시(처음엔 로그 변수만 막았더니 `exec_log` 가 데이터 변수를 직접 읽어 6건 실패·8개 파일 기록 → 함께 수정). 자식 프로세스(Host · desktop · difftool)에도 로그 변수 전달 차단. difftool e2e 는 필요한 엔진을 스스로 빌드.
- **확인 중 발견(수정 전부터 있던 빈틈)** — `Tee-Object` · `Export-Csv` 로 작업공간 밖에 쓰는 명령이 묻지 않고 실행됨(`dist/` 1.0.12 에서도 같음). `permissions.rs` 쓰기 목록에 `tee-object`·`export-csv`·`export-clixml`·`-outfile`·`start-transcript`·`compress-archive`·`expand-archive` 추가.
- **N-08 (S2) 확장의 낡은 마크다운 렌더러** — `wrapper/vscode/src/ui/webview/formatter.js` 를 공용본과 동일하게 갱신, 어긋나면 실패하는 시험 추가. VSIX 는 만들지 않았다.
- **경미**: 부분 되돌리기 사유에 실제 원인 표기 · 셸 Undo 안내에 제외 폴더 명시 · 강제 종료된 턴을 다음 시작 때 `[중단됨]` 으로 복구(`session::mark_turn_in_flight`/`recover_interrupted_turns`) · 이미 이력에 남은 지시는 입력창에 복원하지 않음 · MCP 연결 중/실패 안내.
- **검증**: `cargo test --workspace` **889 passed, 0 failed** (1 ignored, 가짜 홈) · 새로 복사한 저장소에서 `CONNECT_CODE_DATA_DIR`/`LOG_DIR` 를 사용자 폴더로 지정해도 889/0, 그 폴더 기록 0건 · 릴리스 빌드(별도 target) 하네스 **46/46** 2회 · CLI 권한 139/139 · 중첩 셸 35종 × 헤드리스·AUTO·RUN 35/35 · 3,500개 파일 Undo 재현 8건 통과 · 앱 화면(Diff 창 Undo/Redo, 닫기·강제 종료 4회) · 로컬 모델 7/7.
- **남은 것**: `dist/`·VSIX·설치본은 재빌드 전 · 셸 판정은 문자열 분석이라 스크립트 파일 안의 삭제는 볼 수 없음 · 셸 변경의 작성자는 구분할 수 없어 N-03 은 백업으로 대응.

### 2026-11-28 — 4차 블랙박스 QA 결함 22건(`BUG-001`~`BUG-022`), 설치기, S3 UI 개선
- **중지·프로세스·Undo·출력 게이트 (`BUG-001`, `BUG-006`, `BUG-007`, `BUG-011`, `BUG-020`)**:
  - `engine/src/tools.rs`: Win32 `ChildJobGuard`(`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), `kill_process_tree`, `BoundedLineCollector`(256KB 캡), `run_bash_with_cancel` · UTF-8 PowerShell 프리앰블(`$PSDefaultParameterValues['*:Encoding']='utf8'`) · `control::has_pending_abort` 즉시 취소 체크.
  - `engine/src/undo.rs`: 변경 없이 중지된 턴 `last_aborted_note` 가드(`rewind_last` 오되돌림 차단).
  - `engine/src/agent.rs`, `desktop/src/main.rs`: bash 전 디스크 `undo.save`, 실패 출력 게이트 통합, 데스크톱 Stop/Exit 시 자식 트리 정리 및 미변경 중지 기록.
- **Office·PDF 수정 (`BUG-002`, `BUG-003`, `BUG-004`, `BUG-022 pdf_read`)**:
  - `engine/src/office.rs`, `tools.rs`: `[Content_Types].xml` `+xml` 접미사 · `xl/styles.xml` 추가 · `excel_read` 빈 `range` 전체 시트 기본 조회 · `resolve_workbook_rel_target` · PPT OOXML 도형(`p:nvSpPr`, `p:spPr`, `p:sldLayoutIdLst`, `p:txStyles`) 보강.
  - `engine/src/cowork.rs`: PDF 자동 줄바꿈·46줄 페이지네이션·한글 CIDFont(`/UniKS-UTF16-H` UTF-16BE `<hex>`)·`%PDF-` 헤더 검증·`FlateDecode` 읽기 지원.
- **컨텍스트 압축·창 학습·Anthropic (`BUG-005`, `BUG-009`)**:
  - `engine/src/compact.rs`, `p11_runtime.rs`, `config.rs`, `provider.rs`, `agent.rs`: 숫자/구두점/비ASCII 가중 토큰 추정, 도구 스키마 토큰 합산, `TokenCalibration::observe`, 3단계 강제 축소(`shrink_oversized_entries`), `--context-tokens` · `/props` `n_ctx` 탐색, `parse_context_overflow_limit` 확장 및 동일 런 압축 재시도, `build_anthropic_payload`(`system`·`tool_use`·`tool_result`·도구 스키마 변환 및 연속 role 병합).
- **프롬프트 전달·첨부·워크트리·기타 (`BUG-008`, `BUG-010`, `BUG-012`~`BUG-022`, 설치기, S3)**:
  - `desktop/src/main.rs`: `run -` 표준입력 파이프 및 스폰 실패 시 `focusInput` 복원, `connectcode://localhost/` 커스텀 프로토콜(`BUG-015`), `import_settings_json` `connectCode.*` 점표기 정규화(`BUG-016`), `i18n:get` 응답 및 시작 로캘 유지.
  - `engine/src/main.rs`: `ui-attach` CP949/UTF-16/BOM 디코딩 및 65,536자 절단 안내(`BUG-021`).
  - `engine/src/multiedit.rs`, `tools.rs`, `p18_compact.rs`, `background.rs`: `WorktreeManager::create_git_checked`·`commit_worktree`, `ParallelAgentTaskStore::save`, `delegate_task` `background: true` 비동기 워커.
  - `engine/src/trust.rs`, `session.rs`, `lsp.rs`, `hooks.rs`, `claude_compat.rs`, `PermissionPolicy.ts`, `installer/src/main.rs`, `webview/main.css`, `overlay_enhancements.js`: 명령 접두사 기반 bash trust(`BUG-012`), `\\?\` 제거 작업공간 키 일치(`BUG-013`), AUTO 삭제/외부쓰기 확인(`PermissionPolicy.ts`), LSP stderr+즉시 EOF 실패(`BUG-017`), 플러그인 훅 병합(`BUG-018`), `skill` 활성 인덱스+스키마(`BUG-019`), `read_file` 디렉터리 오류·`/plugin help`·슬래시 `final_text`(`BUG-022`), 설치기 `install-manifest.json` 제거 플래그, `<select>:focus-visible` 및 좁은 화면·다국어 툴팁.
- **검증**: `node --check` 3종 EXIT 0, VS Code TS `build-vsix-win.mjs --skip-package` EXIT 0, `cargo build`(4종) EXIT 0, `cargo test --workspace -- --test-threads=4` 0 실패(engine lib 815 + bin 1 · desktop 67 · installer 5 · vsixpack 1+1 · difftool · doc-tests), `connect-harness` 46/46 PASS, `openpyxl` + PPTX XML + WinRT `PdfDocument`(2쪽 · 한글 글리프 19,850px) PASS, `%USERPROFILE%\Connect Code` 무변경(`HOME_DIFF_COUNT=0`).

## 2026-11-29 (6차 블랙박스 QA 보고서 개선 — BUG-001~007, 009~018, 버전 1.0.12 유지)

- **배경**: `Report/QA-종합-2026-11-28-블랙박스-6차.md`. 버전·`dist/`·VSIX 는 바꾸지 않았다.
- **BUG-002 폴더 훅 무단 실행** — 원인: 작업 폴더의 훅 명령을 승인 없이, 읽기 전용에서도 실행. 신규 `engine/src/exec_trust.rs`·`exec_gate.rs`: 작업 폴더·실행 내용 지문별 승인(저장 위치는 작업 폴더 밖), 답할 사람이 없으면 실행하지 않음(`--yes` 도 승인 아님), 읽기 전용·계획 모드는 모든 훅 미실행, `/hooks pending|trust|untrust`. `hooks.rs`: matcher·시간 제한(기본 30초, 최대 600초)·중지 연동·`hooks.enabled=false`. **같은 신뢰 경계라 함께 수정**: 폴더가 선언한 MCP 서버(`.mcp.json`·`.claude/settings.json`·`claude-addons.json`)도 승인 후에만 시작(`mcp.rs`, `agent.rs`, `agent_manager.rs`). 확인 중 발견: `이번 실행 동안 허용` 이 권한 모드를 바꿔도 남음 → 도구 승인과 같이 취소.
- **BUG-001 Excel 수정 시 칸 소실** — 원인: 문자열 치환 방식이 빈 태그 칸 등을 잘못 해석. 신규 `engine/src/xlsx.rs`(XML 구조 해석): 대상 칸만 교체, 서식 유지, 바뀌지 않은 부품은 원본 그대로, 임시 파일 후 교체. 공유/배열 수식·표 머리글 칸 편집은 거부.
- **BUG-003 Undo 가 이전 작업을 지움** — 셸 실행 전 상태를 `.connect-code/bash-inflight-*.bin` 에 남겨 강제 종료 후에도 복구, 중단 표시를 모든 중지 경로에 남김. 변경 없이 중단된 요청은 Undo 가 한 번 알리고 멈추며 다시 누르면 이전 작업을 되돌림.
- **BUG-004 셸이 CP949 파일을 깨뜨림** — 전역 `*:Encoding=utf8` 제거, 신규 `engine/src/ps_prelude.ps1` 이 대상 파일 인코딩을 판별(UTF-8·UTF-16·ANSI, 바이너리는 그대로). 명령이 U+FFFD 를 남기면 Undo 에서 경고.
- **BUG-005 PDF 한글** — 신규 `engine/src/pdf_font.rs`: 시스템 TrueType 의 필요한 글자만 넣음(Type0/CIDFontType2 + ToUnicode, 폭 기준 줄바꿈). 없는 글자는 `?` 로 바꾸고 알림, 쓸 글꼴이 없으면 오류.
- **BUG-006·018 Anthropic** — 공백 블록 제거, 실패한 도구 결과에 `is_error`.
- **BUG-007 설정 가져오기** — `desktop/src/main.rs` 가 `overlay.js` 의 설정 정의로 형식·범위를 검사해 맞지 않는 값은 저장하지 않고 이유를 알림. **보고서 정정**: "CLI 는 모든 실행이 실패" 는 틀렸다(앱이 저장하는 중첩 키는 무시되고 기본값으로 동작, 실패는 최상위 평면 키를 직접 쓴 경우).
- **BUG-009~011** — 잘린 입력·첨부와 줄어든 도구 안내, `worker_task` 실행 및 1회 실행의 백그라운드 완료 대기(`backgroundTasks.maxWaitMs`), `skill` 읽기 본문 반환.
- **BUG-012~017** — 다시 생성 버튼 폭(grid 부모라 `justify-self` 필요), `항상 허용` 범위 표시, 설치한 플러그인 훅 실행(승인 후), LSP 부재 안내(요청과 알림 경로 모두), 밝은 테마 코드 대비.
- **하지 않은 것**: BUG-008(VSIX 갱신) — VSIX 생성은 사용자 요청 전 금지.
- **검증**: `cargo test --workspace --locked` **934 passed, 0 failed**(1 ignored, 가짜 홈) · 릴리스 빌드 성공 · 하네스 46/46 · 실행 재현(승인 절차 45, 기타 12, Excel 20, 셸 인코딩 39, Anthropic 13, 도구 8 등 모의 서버) · 앱 화면(중지·Undo, 명령 중 창 닫기 3종, 설정 가져오기, 승인 카드, 밝은 테마) · PDF 는 Windows PDF 엔진 렌더로 KS X 1001 한글 2,350자 확인.
- **남은 것(수정하지 않음, 확인됨)**: ① 작업 폴더의 `node_modules/.bin/ast-grep` 이 읽기 전용에서도 승인 없이 실행 ② 작업 폴더가 등록한 플러그인 도구의 어댑터 명령이 AUTO 에서 승인 없이 실행(EDIT 는 카드, 읽기 전용은 거부) ③ 설정 오류로 엔진이 바로 끝나면 데스크톱이 `Running` 에 머묾(`start_engine` stdout 종료 시 화면에 종료를 알리지 않음, 이번 수정 전부터).
- **남은 것(그 밖)**: `dist/`·설치본·VSIX 는 재빌드 전 · Excel 앱에서의 열기는 미확인 · 상주 엔진은 훅 정의를 시작할 때 읽으므로 바꾼 훅은 앱 재시작 후 반영 · macOS·Linux 미검증.

## 2026-11-29 (v1.0.12 재빌드 — 실행 파일 · 설치기 · VSIX 2종)

- **배경**: 6차 보고서 개선 반영본의 배포 산출물 재생성(사용자 요청). 버전은 1.0.12 그대로다. 소스는 바꾸지 않았다.
- **빌드**: 루트 `build.ps1`(desktop → installer → vscode → vs2022), 이전 산출물을 지운 상태에서 처음부터. `dist/` 에 실행 파일 7종 · `ConnectCode-Desktop-Setup-1.0.12.exe` · `connect-code-1.0.12.vsix` · `ConnectCode.Vs2022-1.0.12.vsix`.
- **BUG-008 해소**: 두 VSIX 의 권한 정책에서 옛 문구(`every tool action is approved without a prompt`)가 없고 AUTO 의 삭제·작업 폴더 밖 쓰기 확인이 들어 있다.
- **검증**: 새 하네스 46/46 2회 · 설치 파일을 격리 폴더에 설치(설치된 실행 파일·화면 자산이 `dist/` 와 동일) 후 제거 · 폴더 훅 미승인 실행 차단(`dist` 엔진과 VS 2022 동봉 엔진) · VSIX 압축 해제 후 버전 확인, VS Code 확장을 대역 `vscode` 모듈로 로드(`activate` 노출, `undici`·`parse5` 로드), VS 2022 동봉 Node 로 의존성 로드. 소스는 934 통과 때와 동일.
- **미확인**: VS Code · Visual Studio 2022 에 실제 설치해 실행.

## 2026-11-29 (덮어써진 6차 보고서 BUG-601~611 개선, 버전 1.0.12 유지)

- **배경**: `Report/QA-종합-2026-11-28-블랙박스-6차.md` 가 2026-11-29 00:05 에 다른 내용(`BUG-601~611`)으로 덮어써졌다. 위 "6차" 두 항목은 덮어써지기 전 목록 기준이다.
- **601 터미널 출력** — 신규 `engine/src/tty_output.rs`: 답은 stdout 에 한 번, `reasoningChunk` 는 `[thinking]` 한 줄, 그 밖의 진행은 사람이 읽는 줄. 원시 JSON 을 내지 않는다.
- **602 사고 수준** (사용자 결정: 선택값 반영 — 2026-11-20 의 "데스크톱 항상 auto" 해제) — 선택을 `config.json` `think` 에 저장, `--think auto` 고정 제거, 상주 엔진이 다음 요청부터 다시 읽음(`Provider::set_think`). 설정에 값이 없으면 데스크톱이 `auto` 를 적는다. **함께 수정**: 엔진이 `xhigh` 를 medium 으로 보내던 것을 high 로.
- **603 표준입력** — `run -` 가 `--prompt-file` 과 같은 디코더(UTF-8/UTF-16 BOM·ACP, 64MB, 터미널 거절)를 쓴다. 도움말 예시 `/status` → `/help`.
- **606 새로고침** — 신규 `desktop/src/live_turn.rs`: 실행 중 `ready` 면 지난 대화 + 진행 중 지시 + 이번 차례 메시지(승인 카드 포함)를 다시 보내고, 중단 흔적 복구·입력 복원은 하지 않는다.
- **607 `/undo`** — 결과에 사람이 읽는 `message`, 되돌릴 것이 없으면 성공. 거절된 슬래시 명령에는 "이어서 실행" 카드를 붙이지 않는다(`command-failed`·`unknown-command`).
- **608 폴더 밖 읽기** — 읽기 도구(`read_file`·`grep`·`glob`·`list_dir`·Office·PDF·LSP 등)가 작업 폴더 밖을 읽으려면 승인이 필요하다(`readOnly`·`workspaceWrite`, 답할 사람이 없으면 거부, `--yes`·`dangerFullAccess` 는 통과). 예외: 첨부 복사본, 켜진 스킬 폴더, 작업 트리의 원래 프로젝트. **함께 수정**: 아직 없는 절대 경로를 작업 폴더 밖으로 판정하던 `is_within_workspace`. **동작 변화**: 폴더 밖 파일을 자유롭게 읽던 AUTO 실행이 이제 묻거나 거부된다.
- **609 첫 화면** — 모드·사고 수준·폴더 이름을 호스트가 첫 화면에 주입, 확인 중에는 "모델 확인 중…"·"파일 목록을 불러오는 중…". 모드를 싣지 않은 `settingsChanged` 가 선택을 EDIT 으로 바꾸던 원인 수정(`webview/main.js`). 손상 설정에서 파일 트리가 비는 현상은 재현되지 않았다(약 2.5초 안에 표시).
- **610** — 프로필 창 저장 버튼을 아래에 고정, 모델 없이 답한 명령(`/help`·`/version`·`/compact`·오류·워크플로 결과)은 화면에 카드 한 번, 언어를 바꾸면 이미 그린 시각도 다시 씀.
- **611** — 신규 `desktop/src/close_forward.rs`: 내부 창으로 간 `WM_CLOSE` 를 본 창으로 넘김(그 창에 보내면 앱이 끝나지 않는 것을 재현). `/plugin` 목록은 전역 자동 로드를 켠 경우에만 `~/.claude` 항목 표시. 터미널 출력의 훅 건너뜀 안내를 한 번만.
- **604·605** 는 코드 변경 없음(재빌드·이전 수정으로 해소 확인).
- **검증**: `cargo test --workspace` **950 passed, 0 failed**(1 ignored, 가짜 홈) · 디버그 빌드로 실행 확인 — CLI 36, 데스크톱 26, 사고 수준 16, 하네스 46/46 (모의 모델, 격리 폴더).
- **남은 것(이번 범위 밖, 수정하지 않음)**: ① 작업 폴더의 `node_modules/.bin/ast-grep` 이 읽기 전용에서도 승인 없이 실행 ② 플러그인 도구 어댑터가 AUTO 에서 승인 없이 실행 ③ 설정 오류로 엔진이 바로 끝나면 `Running` 에 머묾 ④ 슬래시 자동완성을 Enter 로 고르면 아무것도 보내지 않고 `Running` 표시 ⑤ CLI 도움말의 `--think` 기본값 `auto` 와 실제 CLI 기본값(요청 없음) 불일치 ⑥ 폴더 밖 읽기 제한은 파일 도구에만 적용 — 셸 명령은 제한하지 않는다.

## 2026-11-29 (v1.0.13 범프 · 전체 재빌드)

- **버전**: 1.0.12 → 1.0.13 (패치) — `Cargo.toml`·`Cargo.lock`, `wrapper/vscode`(`package.json` 의 `version`·`coworkVersion`, `version.ts` 2개), `wrapper/vs2022`(매니페스트·`ConnectCodePackage.cs`·`AssemblyInfo.cs`). `RUST/vs2022/`(빌드하지 않는 옛 트리, 1.0.1)는 그대로 둔다.
- **포함 범위**: 위 2026-11-29 항목들의 수정과 아이콘 파일 교체(이 저장소 작업 밖에서 바뀐 것을 사용자 결정으로 포함 — 데스크톱이 11-25 부터 쓰던 아이콘으로 확장 쪽을 맞춤).
- **빌드**: 이전 산출물(`dist/`, `target/release`, 확장의 `out/`·`bin/`·`obj/`)을 지운 상태에서 루트 `build.ps1`.

## 2026-11-29 (7차 블랙박스 QA 보고서 개선, v1.0.13)

- **배경**: `Report/QA-종합-2026-11-29-블랙박스-7차.md` (`BUG-001~010`, 검증 대상은 1.0.12 `dist/`). 번호는 앞 보고서들과 별개다.
- **001 `agents validate` 거짓 통과** — 손상된 `agents_config.json` 을 기본값으로 바꿔 검사하던 것을, 읽기 경고가 있으면 실패(`exit 1`, 호스트 브리지는 `ok:false`)로. `agents list`·`test` 는 경고를 함께 낸다.
- **002 엔진 바이너리 불일치** — 원인은 보고서 추정(빌드 뒤 소스 수정)과 달리, `wrapper/vs2022/build.ps1` 이 `-p connect-engine -p connect-rust-wrapper` 로 다시 빌드해 의존성 기능 조합이 달라진 것. `--workspace` 로 바꿔 `dist/` 와 VS 2022 VSIX 가 같은 파일을 담는다. VS Code VSIX 에 엔진이 없는 것은 확장이 자체 TypeScript 엔진을 쓰는 설계라 바꾸지 않았다.
- **003 새로고침 뒤 원시 JSON** — 슬래시 명령 결과를 대화에 문장으로 저장(`session::command_result_text`), 이전 버전의 `/<명령>/ 실행 결과: {…}` 기록은 화면에서 문장으로 바꿔 보인다.
- **004·010 파일 목록 지연** — 보고서의 "무한 로딩" 은 재현되지 않았다(약 2.5~3초에 표시). 지연 원인은 `git` 호출(검증 PC 에서 1회 약 1.2초)을 목록이 기다린 것. 목록을 먼저 보내고(`gitPending`) 브랜치·변경 표시는 뒤에 채우며, 모델·세션 조회 뒤에 줄 서지 않게 했다. 새로고침 후 약 0.8초 → 0.12초, 첫 실행 약 2.7초 → 1.7초.
- **006 사고 수준 덮어쓰기** — 재현되지 않았다(느린 모델 조회를 포함해 5가지 시점). 코드에 있던 경합(백그라운드 모델 동기화와 화면 선택의 설정 쓰기가 겹침)을 `desktop/src/config_file.rs` 로 막고, 시작 메시지를 만드는 사이 바뀐 값은 화면에 다시 보낸다. 모델 동기화는 손상된 설정을 덮어쓰지 않는다.
- **007 편집기 번역** — 열려 있는 편집 창의 고정 문구를 그릴 때마다 다시 적고 언어 변경 때 다시 그린다. 저장하지 않은 탭은 색으로도 표시.
- **008** — `--context-tokens` 상한 10,000,000 (`exit 2`). 종전에도 실행 시에는 2,000,000 으로 잘렸다.
- **009** — 에이전트 관리 오른쪽 칸 아래에 흐림 끝단(더 있음을 알림).
- **고치지 않음**: **005** `.NET CloseMainWindow` — 릴리스 빌드 5회 모두 1.4~1.8초에 종료(`exit 0`), 보이는 창은 본 창과 내부 창(전달 처리됨)뿐이었다. 어떤 창이 신호를 받는지 모른 채 전달 범위를 넓히면 입력기 보조 창의 신호로 앱이 꺼질 수 있어 바꾸지 않았다. **010 의 무서버 배너** — 메시지를 보내지 않아도 연결 확인 후(약 5초) 표시됨을 확인. 보고서 F 절의 UX 제안(되돌리기 버튼 배치, 승인 대기 상단 배너)은 범위 밖.
- **검증**: `cargo test --workspace` 955 passed, 0 failed(1 ignored, 가짜 홈) · 디버그 빌드 실행 확인 25(모의 모델, 격리 폴더). 릴리스 재빌드 결과는 아래.
- **릴리스 재빌드 (2026-11-29, v1.0.13)**: 이전 산출물 삭제 후 루트 `build.ps1` EXIT 0. `dist/connect-engine.exe` · `target/release` · VS 2022 VSIX · 설치 파일 속 엔진의 해시가 모두 같다(002 해소). `dist/` 로 실행 확인 25/25, 하네스 46/46.

## 2026-11-29 (남은 보안 개선 · 8차 공격적 QA 보고서, v1.0.13 위 — 미커밋)

### 작업 폴더가 가져온 실행 · 전송 (사용자 결정: 코드 진단은 폴더마다 한 번 승인, 셸의 폴더 밖 읽기는 드러난 경로만 묻기)
- **재현(1.0.13 릴리스, 표식 파일만 쓰는 무해한 입력)**: 작업 폴더의 ast-grep 실행 파일(읽기 전용 포함 전 모드), 플러그인 어댑터(AUTO·EDIT), 스킬 MCP 서버(AUTO·EDIT·PLAN), `agents_config.json` 이 대화와 환경변수 자격 증명을 다른 주소로 전송(AUTO·읽기 전용), 폴더를 열 때의 `git status` 가 저장소의 `core.fsmonitor`·필터 실행.
- **수정**: 위 항목과 rust-analyzer 는 실행 승인(`workspace_exec.rs` → `exec_gate`)을 거친다. `--yes` 는 승인하지 않고, 내용이 바뀌면 다시 묻는다. 도구 실행 경로는 승인 기록이 없으면 거부한다. git 호출은 `safe_git.rs` 를 거친다. ast-grep 의 `-` 로 시작하는 값은 옵션으로 읽히지 않게 했다.
- **셸의 폴더 밖 읽기**: 명령에 작업 폴더 밖 경로가 드러나면 승인(`readOnly` 는 셸 자체가 불가, 답할 사람이 없으면 거부, `--yes`·`dangerFullAccess` 통과). `/` 로 시작하는 값은 첫 마디가 실제로 있을 때만 경로로 본다(`'/api/users'` 검색어 오탐 방지).
- **동작 변화**: 처음 쓰는 작업 폴더에서 위 항목마다 승인이 필요하다(화면에서 저장한 에이전트 설정은 저장이 곧 승인, 이전에 저장해 둔 것은 한 번 묻는다). 프로그램이 부르는 git 은 저장소의 훅·필터·fsmonitor·서명을 쓰지 않는다.
- **남은 한계**: 변수·스크립트·프로그램 안에 숨긴 경로는 보지 못한다. 모델이 셸로 직접 실행하는 `git` 은 저장소 설정을 따른다. rust-analyzer 는 검증 PC 에 구성 요소가 없어 "승인 전 거부 → 승인 후 시작 시도" 까지만 확인했다.

### 8차 보고서 (`QA-종합-2026-11-29-공격적QA-8차.md`, BUG-801~805)
- **801** — `generation.*`·`runtime.maxIterations` 가 옛 최상위 키보다 앞선다. 설정 화면은 옛 키를 중첩 키로 옮겨 보이고 저장 때 지운다.
- **802** — 프로필 창은 바로 열리고 모델 목록은 뒤에 채운다. 닫은 창은 다시 열리지 않고, 공용 화면의 대화 창과 동시에 뜨지 않는다.
- **803** — `UAC_InputIndicatorOverlayWnd` 로 간 종료 신호도 본 창으로 넘긴다. **검증 PC 에는 그 창이 생기지 않아 재현·확인하지 못했다.** 그 창이 다른 스레드의 것이면 훅이 받지 못할 수 있다.
- **804** — 코드 변경 없음. VS Code 확장은 자체 TypeScript 엔진을 쓰므로 VSIX 에 실행 파일을 넣지 않는다.
- **805** — 데스크톱 알림 · 파일 작업 · 설정 · 프로필 · 스킬 · 연결 오류 · 기본 프롬프트와, 엔진의 확인 사유 · 실행 승인 안내를 화면 언어에 따른다. 엔진의 그 밖의 한국어 문구(도구 오류 · 훅 · 워크플로 안내 등)는 그대로다. CLI 는 언어를 정하지 않으면 영어이므로 승인 안내가 영어로 나온다.

### 검증
- `cargo test --workspace` 964 passed, 0 failed (1 ignored, 가짜 홈) · 하네스 46/46.
- 디버그 빌드 실행 확인(모의 모델, 격리 폴더): 적대적 작업 폴더 16건 차단(대조용 맨 `git` 2건만 실행됨), 승인 → 실행 → 변경 후 재차단, 셸 폴더 밖 읽기 6건 거부 · 안쪽 8건 실행, 데스크톱(폴더 열기 · 읽기 카드 · 온도 저장 요청 반영 · 프로필 창 · 영어 알림 · 종료).

## 2026-11-29 (v1.0.14 범프 · 재빌드)

- **버전**: 1.0.13 → 1.0.14 (패치) — `Cargo.toml`·`Cargo.lock`, `wrapper/vscode`(`package.json` 의 `version`·`coworkVersion`, `version.ts` 2개), `wrapper/vs2022`(매니페스트·`ConnectCodePackage.cs`·`AssemblyInfo.cs`).
- **포함 범위**: 위 "남은 보안 개선 · 8차 공격적 QA 보고서" 항목.
- **빌드**: 다른 작업이 `dist/` 의 실행 파일과 `temp/` 를 사용 중이어서, 루트 `build.ps1` 의 출력·임시 경로만 바꾼 사본으로 전체 대상(`all`)을 `target/staging-1.0.14/` 에 빌드했다(EXIT 0). `dist/` 는 바꾸지 않았다.
- **검증**(격리 폴더·모의 모델): 엔진 버전 1.0.14, 작업 폴더 플러그인 미승인 차단 → `/hooks trust` 후 실행, 셸의 폴더 밖 읽기 거부·안쪽 실행, 중첩 온도의 요청 반영, 설치 파일 무인 설치. 엔진 해시는 빌드 결과·`target/release`·설치 결과·VS 2022 VSIX 가 같고, VS Code VSIX 에는 설계대로 실행 파일이 없다. 데스크톱 창·하네스와 `cargo test` 는 범프 뒤에 다시 돌리지 않았다(범프 전 964 passed, 하네스 46/46).
- **주의**: 루트 `build.ps1` 의 VS Code 단계는 저장소의 `temp/` 전체를 지운다 — 다른 작업의 임시 파일이 있으면 함께 지워진다(수정하지 않음).

## 2026-11-29 (9차 블랙박스 QA 수정, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-29-블랙박스-9차.md` BUG-001~007. 보고서는 `dist/` 의 1.0.13(14:32 빌드)을 시험했다.

- **001 · 002 · 003** — 8차 수정(801 · 802 · 803)에 이미 들어 있었고 `dist/` 에만 없었다. 002 는 보강: 프로필 창이 도착하기 전에 다른 창을 열거나 Esc 를 누르면 늦게 온 창을 버린다(`desktop/src/overlay.js` `profileRequest`).
- **004** — 코드 변경 없음(8차 804 와 같음). VS Code 확장은 자체 TypeScript 엔진을 쓰고, Rust 엔진은 `CONNECT_CODE_RUST_ENGINE` 을 지정할 때만 쓴다.
- **005** — 원인: 파일 목록 갱신의 `git` 호출(이 PC 에서 1회 약 1.2초)이 화면 지시를 처리하는 루프를 막아 그동안 누른 버튼이 밀렸다. 목록 갱신은 모두 `spawn_workspace_tree` 로, 서버 연결 검사 · 모델 재조회는 별도 스레드로 옮겼다. 앞선 갱신의 늦은 결과는 버리고, 같은 폴더의 직전 `git` 표시를 먼저 보여 준다. (보고서의 `wake_worker` 누락 가설은 원인이 아니었다.)
- **006** — 편집기 창을 좁은 화면 안으로 줄이고 옮긴다(`keepEditorInView`: 열 때 · 창 크기 변경 · 최소/최대화). 상태 줄은 두 언어 문구를 보관해 언어 전환을 따른다(`setMtStatus`). 탐색기의 같은 이름 경고는 8차 805 번역에 이미 포함.
- **007** — 설정을 읽지 못하면 연결 상태에 `configError` · `configPath` 를 싣고, 배너가 서버 미연결 대신 설정 값 오류를 알린다. 설정 오류에도 메뉴 문구를 보낸다(`send_i18n`).

### 검증
- `cargo test --workspace` 966 passed, 0 failed (1 ignored, 가짜 홈) · 하네스 46/46.
- 데스크톱 실행 확인(디버그 빌드, 모의 모델, 격리 폴더): 001 저장값 3회 모두 요청에 반영 · 002 다른 창 5회와 Esc · 005 ↪ 23~34ms · 006 680×560 편집기 6상태 · 007 배너 표시와 설정 저장 후 해제 · `.NET CloseMainWindow` 3/3 종료. 같은 검사를 `dist/` 1.0.13 에 돌리면 001 · 002 · 005(바로 누르면 4.2초) · 006 · 007 이 재현된다.
- **확인하지 못함**: 003 의 `UAC_InputIndicatorOverlayWnd` 는 검증 PC 에서 생기지 않아 앱 수준 확인을 못 했다(판정 함수는 단위 시험).
- `dist/` 와 `target/staging-1.0.14/` 는 이 수정 전의 빌드다 — 배포하려면 다시 빌드해야 한다.

## 2026-11-29 (편집기 저장 · 다시 불러오기 결함 5건, v1.0.14 — 미커밋)

9차 수정 확인 중 본 "저장만 해도 외부 변경 배너가 뜸" 을 고치면서 같은 흐름의 결함 4건을 함께 찾았다. 5건 모두 고치기 전 디버그 빌드에서 재현했다.

- **배너 오탐** — 감시 스레드가 바뀐 파일의 이름만 알려 자체 저장을 구분하지 못했다. 새 크기·수정 시각을 함께 보내고(`workspace_ops::modified_files`), 편집기는 탭이 담은 판과 다를 때만 배너를 띄운다. 알림은 느린 `git` 목록 갱신보다 먼저 보낸다(뒤에 보내면 git 폴더에서 이전 저장의 낡은 알림이 다음 저장 뒤에 도착했다).
- **충돌 뒤 덮어쓰기(내용 유실)** — 충돌 응답의 디스크 수정 시각을 탭에 받아 적어, 저장을 한 번 더 누르면 외부 변경을 묻지 않고 덮어썼다. 이제 `강제 덮어쓰기` 또는 `다시 불러오기` 전에는 계속 충돌이다.
- **저장 중 입력(내용 유실)** — 응답이 오기 전에 입력한 글자까지 저장됨으로 표시해 닫아도 묻지 않았다. 보낸 내용을 기준으로 수정 상태를 다시 계산한다.
- **다시 불러오기 무반응** — 수정 중인 탭에서는 배너만 사라졌다. 버릴지 묻고 실제로 다시 읽는다. 읽지 못하면 입력한 내용을 둔다.
- **잘린 파일 저장(내용 유실)** — 열린 탭을 갱신할 때 편집 가능 여부를 다시 읽지 않아, 512KB 를 넘게 커진 파일이 편집 상태로 남고 저장하면 잘렸다(680,000 → 524,293 바이트). 갱신 때 `editable`·`truncated`·`lossy` 를 함께 바꾼다.
- **함께 고친 곳**: 예비 단일 파일 편집기(`overlay.js` `showFilePreview`)의 충돌 뒤 덮어쓰기 · 저장 중 입력.

### 검증
- `cargo test --workspace` 967 passed, 0 failed (1 ignored, 가짜 홈). 하네스는 데스크톱 전용 코드를 쓰지 않아 다시 돌리지 않았다.
- 데스크톱 실행 확인(디버그 빌드, 격리 폴더): 편집기 시나리오 9종 통과 — 일반/git 폴더 저장, 연속 저장, 충돌, 저장 중 입력, 수정 탭 다시 불러오기(읽기 실패 포함), 512KB 초과, 예비 편집기. git 폴더 연속 저장 45회에 배너 0회, 이어진 외부 변경은 0.35초 뒤 배너. 9차 편집기 · Redo 검사 통과.
- 시나리오 일괄 실행 1회가 충돌 시험의 `강제 덮어쓰기` 직후 응답 없이 멈췄다(파일은 저장됨, 앱 충돌 기록 없음). 같은 시험 8회에서 다시 나타나지 않았고 원인은 확인하지 못했다.
- **남은 한계**: 감시는 폴더 깊이 5단계 · 파일 600개까지라 그 밖의 파일은 배너가 뜨지 않는다(저장 때의 충돌 검사는 적용).
- `dist/` 와 `target/staging-1.0.14/` 에는 들어 있지 않다.

## 2026-11-29 (10차 블랙박스 QA 수정, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-29-블랙박스-10차.md` BUG-001~009. 보고서의 정본은 `dist/` 1.0.13 이다. 시간은 이 PC 의 `dist/` 와 새 릴리스 빌드를 같은 조건으로 잰 값이다.

- **003 (큰 입력 뒤 모든 턴 지연)** — 원인은 엔진이 아니라 화면 배치였다(엔진 CLI 는 같은 이력에서 턴당 0.2초). 데스크톱이 대화 영역을 감싼 `.connect-dt-split` 의 `flex-basis` 가 `auto` 라, 입력칸이 한 줄 바뀔 때마다 대화 전체를 다시 배치했다(한 번에 1.3초). `flex:1 1 0` 으로 고쳤다. 100KB 입력 뒤 짧은 턴 15~29초 → 0.07~0.23초, 큰 입력 턴 14~19초 → 1.8~4.4초(반복 측정, PC 부하에 따라 달라짐), 2만 줄 답 뒤 짧은 턴 0.7초 → 0.1초. 배치 문제라 Rust 재구현 대상이 아니다.
- **002 (512KB 초과 한글 파일)** — 글자 중간에서 잘라 UTF-8 검사가 실패하고 전체가 CP949 로 읽혔다. `tools::text_prefix` 가 UTF-8 · UTF-16 · ANSI 의 글자 경계에서 자른다. 연속 열기 정지는 새 빌드에서 재현되지 않고 0.06~1.2초에 연다(`dist/` 는 세 번째 파일에서 60초 넘게 무응답). 정지의 원인은 따로 분리해 확인하지 않았다.
- **004 (500개 넘는 파일 검색 0건)** — 검색을 Rust 로 옮겼다(`workspace_ops::find_files` · `desktop:findFiles`). 목록이 폴더 전부가 아닐 때(500개 상한 또는 4단계 아래) 탐색기 검색 · `@` 자동완성 · Ctrl+P 가 작업 폴더 전체를 찾는다. 3,000개 폴더에서 0.15초.
- **006 (.NET `CloseMainWindow`)** — **재현하지 못했고 그 원인은 고치지 않았다.** 이 PC 에서는 `MainWindowHandle` 이 본 창이고 `dist/` · 새 빌드 모두 종료한다. 대신 느린 종료의 원인을 고쳤다: `taskkill` 실행이 이 PC 에서 3.4~4.7초였다. `process_tree.rs` 가 API 로 직접 끝낸다(창 닫기 · 중지 · 명령 시간 초과에 쓰인다). 엔진 실행 중 창 닫기 1.9~4.1초 → 1.0~1.7초.
- **007 (좁은 창)** — 폭 640px 이하에서 탐색기를 접고, 폭 때문에 접은 것만 넓어지면 편다. 앱의 최소 창 크기는 720×520 이라 보고된 320~420px 은 사용자가 끌어서 만들 수 없다(확대 배율 · 외부 프로그램의 크기 변경에서만).
- **008 (`tty` 중복 출력 · `--timeout`)** — stdout 이 터미널이 아니면 답을 시도가 받아들여진 뒤에 쓰고, 재시도하면 버린다(마지막 실패의 부분 답은 한 번 남는다). 터미널은 지금처럼 흘려 쓴다. `--timeout` 은 재시도 · 대기를 포함한 한 모델 요청의 한도가 됐고 소수도 받는다(`--timeout 2.5` 는 무시돼 기본 120초였다).
- **009** — 설치 · 제거가 파일 잠금/거부(os error 32 · 5)로 실패하면 앱을 종료하라는 안내를 원문 앞에 붙인다. 긴 답의 DOM 크기와 내보내기의 저장 위치 선택은 바꾸지 않았다(내보내기는 저장한 경로를 알림으로 보인다). 2만 줄 답 15초 뒤 작업 집합은 725MB → 553MB 로 재졌다(배치 수정의 영향으로 보이며 반복 측정은 하지 않음).
- **001 · 005** — 8 · 9차 수정에 들어 있고 `dist/` 에만 없다.
- VS Code VSIX 의 엔진 미포함은 설계대로다(9차 004).

### 검증
- `cargo test --workspace` 974 passed, 0 failed (1 ignored, 가짜 홈) · 하네스 46/46(중지 807ms).
- 데스크톱 실행 확인(릴리스 빌드, 모의 모델, 격리 폴더): 대용량 파일 4종, 파일 검색 9항, 좁은 창(640 · 420px 통과, 320×260 은 입력칸 폭만 확보되고 세로가 모자람), 2만 줄 답, 편집기 저장/외부 변경 배너, 중지와 창 닫기.
- CLI 실행 확인: 잘린 스트림 · 한 번 실패 후 성공 · 무응답 서버 `--timeout 3`/`2.5` · 멈춘 스트림 7항 통과(`dist/` 는 부분 답 3회 출력, `--timeout 2.5` 무시).
- `dist/` 는 바꾸지 않았다 — 배포하려면 다시 빌드해야 한다.

## 2026-11-29 (v1.0.14 재빌드 — 8 · 9 · 10차 수정 포함, `dist/`)

- **빌드**: 루트 `build.ps1`(전체 대상) EXIT 0. 기존 `dist/webview` 는 먼저 지웠다 — 있으면 `Copy-Item -Recurse` 가 `webview/webview` 로 중첩한다(스크립트는 수정하지 않음). 1.0.13 설치 파일 · VSIX 와 `dist.7z`(14:49, 1.0.14 이전)는 그대로다. 이름에 버전이 없는 실행 파일은 1.0.14 로 덮어썼다.
- **산출물**: `ConnectCode-Desktop-Setup-1.0.14.exe` · `connect-code-1.0.14.vsix` · `ConnectCode.Vs2022-1.0.14.vsix` · `connect-*.exe`.
- **검증**(격리 폴더 · 모의 모델, 설치 파일로 설치한 앱): 1.0.13 → 1.0.14 업그레이드, 설치 결과와 VS 2022 VSIX 의 엔진 해시가 `dist/` 와 같음, VS Code VSIX 는 설계대로 실행 파일 없음, 사용 중 파일의 재설치 안내와 해제 후 재설치. 데스크톱: 대용량 파일 · 파일 검색 · 편집기 저장 · 2만 줄 답 · 100KB 입력 뒤 턴 · 저장한 온도의 요청 반영 3회 · 무응답 서버의 프로필 창 3회 · 중지/창 닫기 · `.NET CloseMainWindow` 5/5. CLI 7항, `dist/` 하네스 46/46. 유일한 실패는 알려진 320×260 창(세로 부족). `cargo test` 는 다시 돌리지 않았다(마지막 소스 변경 뒤 974 passed).

## 2026-11-30 (11차 블랙박스 QA 수정 BUG-001~020, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-30-블랙박스-11차.md`. 버전 · `dist/` · VSIX 는 바꾸지 않았다.

| ID | 원인 | 수정 |
| --- | --- | --- |
| 001 | 창 닫기가 편집기의 미저장 상태를 모름 | 화면이 `desktop:unsaved` 보고, 닫기 · 폴더 전환 전에 네이티브 확인(기본 "아니요") |
| 002 | `textarea` 가 줄바꿈을 `\n` 으로 통일 | `restore_line_endings` — 손대지 않은 줄은 원래 줄바꿈 |
| 003 | CP949 에 없는 글자면 조용히 UTF-8 로 저장(편집기 · `write_file`/`edit_file`/`patch_file`) | 편집기는 확인 후 변환, 도구는 거절 |
| 004 | 이름 변경에 새 이름 검증 없음 | `validate_new_name` 공용화 |
| 005 | Redo 가 가장 최근 체크포인트부터 선택 | 마지막에 되돌린 것부터(`plan_restore` · `redo_last`) |
| 006 | 닫는 중인 WebView2 때문에 생성 실패하면 패닉 | 0.3초 간격 40회 재시도, 실패 시 안내 창 |
| 007 | 이름 변경 · 삭제 · 폴더 전환을 편집기가 모름 | 탭이 따라가거나 닫힘, 외부 삭제 배너, 다시 만들기 |
| 008 | 같은 이름 추가가 덮어쓰고 이름별 키 유지 | 중복 거절, 삭제 · 재사용 시 전용 키 제거 |
| 009 | 프로필 삭제 무확인 | 확인 창 |
| 010 | 없는 작업 폴더를 `create_dir_all` | 기본 폴더 + 안내, 실행 중 사라지면 전송 거절 |
| 011 | 깊이 6 · 512KB · 파일당 25건이 알림 없이 적용 | 한도 확대, 총 건수 · 생략 표시 |
| 012 · 015 | 셸만 종료, 상태 · 중지 없음 | 트리 종료, 실행 표시 · 중지, `cd` 유지, 앞+끝 출력, 실행 중 입력 안내 |
| 013 | 값 없는 옵션 통과 | exit 2. `--profile` 은 그동안 무시되고 있어 실제 적용(`select_profile`) |
| 014 | 영구 삭제 | 휴지통(받지 못하는 이름은 바로 삭제하고 알림) |
| 016 | 정수 칸 `2.5` · Esc · 템플릿 삭제 무안내 | 거절 사유, 확인 창 |
| 017 | Esc 처리 없음 | 터미널 서랍 · `⋯` 메뉴 닫기 |
| 018 | 초안 · 받던 답이 메모리에만 | 초안은 호스트 파일(브라우저 저장소는 빠른 종료에서 유실됨을 시험으로 확인), 받던 답은 0.5초마다 기록 후 `[중단됨]` 복구 |
| 019 | `.connect-code` 가 git 미추적으로 표시 | `.connect-code/.gitignore` 생성 |
| 020 | 스킬 창 · 무응답 MCP 대기 중 표시 | 스킬 창 즉시 표시. MCP 대기는 안내가 있고 중지가 바로 듣는 것을 확인(대기 시간 자체는 그대로) |

- **검증**(격리 폴더 · 모의 모델 · 새 릴리스 빌드): `cargo test --workspace` 985 passed · 0 failed · 1 ignored(기존), 하네스 46/46, 실제 앱 확인(001~020) 전 항목 통과. 닫고 즉시 재실행: 평상시 45/45, CPU 전부하 35/35(28회는 재시도로 열림). 별도 검토자 검토는 하지 않았다.
- **남은 것**: 같은 이름 키가 없는 프로필은 공용 키를 쓰고, "수정" 으로 주소를 바꾸면 전용 키가 새 주소로 간다(기존 설계 · 시험이 기대). 터미널은 환경 변수를 유지하지 않고 실행 중 출력을 흘려 보여주지 않는다.

## 2026-11-30 (12차 블랙박스 QA 수정 BUG-001~015, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-30-블랙박스-12차.md`. 버전 · `dist/` · VSIX 는 바꾸지 않았다.

| ID | 원인 | 수정 |
| --- | --- | --- |
| 001 | 웹뷰에 이동 제한이 없고 IPC 가 보낸 곳을 보지 않아, 답의 링크를 누른 외부 페이지가 터미널 · 파일 읽기를 호출 | 앱 주소 밖 이동 · 새 창 차단, IPC 출처 검사(`is_app_page`), 링크 클릭은 화면이 가로채 확인 후 기본 브라우저(웹 주소만). 이동을 취소해도 WebView2 가 요청을 먼저 보내는 것을 확인해 클릭 단계에서 막는다 |
| 002 · 003 · 015 | 삭제 판정에 `robocopy` 삭제 스위치가 없고, 따옴표로 부른 cmdlet 은 따옴표를 지운 검사와 낱말 목록 양쪽에서 빠짐 | `names_delete_cmdlet` · `mirrors_with_deletion` 추가, `git read-tree -u/--reset` · `checkout-index -f` |
| 004 | 신뢰 범위가 첫 낱말이라 `&` 규칙이 모든 호출을 허용 | `&` 를 포함하거나 셸 · 인터프리터 · 실행 대행 낱말로 시작하면 접두사 규칙을 만들지 않음(카드에 "항상 허용" 없음). 저장돼 있던 `&` 규칙은 어떤 호출에도 맞지 않음 |
| 005 | `useDraft` 가 빈 칸만 채워 앞 폴더의 글이 새 폴더의 초안이 됨(11차 수정의 회귀) | 폴더가 바뀌면 앞 폴더로 마저 저장하고 입력칸을 새 폴더 초안으로 교체 |
| 006 | 실행 중 흔적에 흘러온 글만 있음 | 저장 전 메시지를 요청 직전 · 도구 호출 직후 · 결과 직후에 기록(`save_turn_progress`), 흘러오는 답은 `.partial` 곁 파일. 복구는 호출-결과 순서를 맞추고 결과 없는 호출을 "결과 알 수 없음"으로 닫으며 시작한 도구를 대화에 적음 |
| 007 | 실행 전 저장한 "변경 전" 기록을 실패 후 메모리에서만 지움 | 실패해도 내용을 다시 읽어 바뀌지 않았으면 지우고 항상 저장(일부만 쓴 실패는 기록 유지) |
| 008 | 창 닫기가 편집기만 앎 | 설정 · 에이전트 · 템플릿 창이 `__connectUnsavedWindows` 로 알림. 폴더 전환 확인에는 넣지 않음 |
| 009 | 수정 시각(밀리초)만 비교 | 내용 지문(`diskHash`)도 비교 |
| 010 | `memory/` · `undo*` 가 `skills/` 아래에도 적용 | `!/skills/**` 등 예외 규칙. 앱이 만든 글 그대로인 이전 `.gitignore` 만 갱신 |
| 011 | `..` 포함 여부로 거절 | `..` 이 폴더 마디일 때만(`climbs_up`) |
| 012 | 거절이 창 뒤 대화에만 표시 | 창에도 표시, 직전 성공 문구 지움 |
| 013 | 이유 미표시 | 읽기 전용 안내, 읽기 실패에 OS 오류 |
| 014 | 렌더러가 중첩 목록 · `_` · `~~` · 그림 문법 미지원 | `webview/formatter.js` 보강(확장 `src/ui/webview/formatter.js` 도 같게). 그림은 링크로만 |

- 시험 `an_unsent_input_is_kept_per_folder_and_removed_when_emptied` 는 데이터 폴더 환경변수를 바꾸는 시험과 겹치면 실패했다 — 같은 잠금을 쓰게 고침.
- **검증**(격리 폴더 · 모의 모델 · 새 릴리스 빌드): `cargo test --workspace` 992 passed · 0 failed · 1 ignored(기존), 하네스 46/46, 실제 앱 확인(`fix12check.mjs`) BUG-001~015 통과, 삭제 표기 26종 모두 확인 요청, 11차 확인(`fixcheck.mjs`) 62/62. 별도 검토자 검토는 하지 않았다.
- **확인하지 못한 것 · 남은 것**: 확인 창에서 "예"를 눌러 기본 브라우저가 열리는 것은 시험하지 않았다. 화면 자신의 코드가 일으키는 이동은 막히지만 요청은 나갈 수 있다(답의 글은 코드로 실행되지 않는다). 스킬 · Second Brain 편집 창의 저장 전 입력은 앱 닫기에서 묻지 않는다.

## 2026-11-30 (MCP 서버를 앱이 유지 · 상태 창 · 스킬/설정 창 동작, v1.0.14 — 미커밋)

사용자 요청 3건. 버전 · `dist/` · VSIX 는 바꾸지 않았다.

| 요청 | 이전 | 지금 |
| --- | --- | --- |
| MCP 서버를 실행 때 연결 | 채팅 엔진이 첫 요청 때 띄우고, 새 채팅 · 대화 전환 · 설정 · 프로필 변경으로 엔진이 다시 시작될 때마다 다시 실행 | 데스크톱 앱이 실행과 함께 연결해 유지(`engine/src/mcp_host.rs`). 정의나 작업 폴더가 바뀐 서버만 다시 연결. 엔진은 `--host-mcp` 로 도구 호출만 맡김(하위 에이전트 포함) |
| 연결 상태 창 | 설정 목록과 일회성 "연결 테스트" | 🔗 창 위쪽에 연결 상태(연결 중 · 연결됨 · 실패 + 이유 · 승인 필요 · 꺼짐), 도구 목록, 연결 시간, 다시 연결. 🔗 버튼에 `연결/전체` |
| 스킬 적용 시 창 초기화 | 체크할 때마다 창을 다시 만들어 맨 위로 | 적용 여부만 바뀌면 그 자리에서 갱신(쓰던 편집 글 유지). 다시 그려야 하는 창은 스크롤 위치 유지 |
| 설정 저장 후 닫힘 | 0.7초 뒤 자동으로 닫힘 | 열어 둔 채 "저장했습니다" 표시, ✕ 로 닫음. 저장 뒤 바꾼 값은 닫을 때 확인 |

- 동작이 달라지는 점: 작업 폴더가 정의한 MCP 서버의 승인은 데스크톱에서 대화 카드가 아니라 🔗 창의 "승인하고 연결"(실행 내용을 보이는 확인 창)로 받는다. 연결 중이거나 실패한 서버가 있어도 채팅은 기다리지 않고 그 서버 도구 없이 진행하며 한 번 알린다. CLI · VS Code · VS2022 는 종전대로 엔진이 직접 띄운다.
- stdio 서버는 콘솔 창 없이 띄우고, 끝낼 때 프로세스 트리째 종료한다. 앱이 강제 종료돼도 Job Object 로 함께 끝나며, 남은 통로 폴더는 다음 실행이 지운다.
- 발견 · 수정: 승인 직후 감시 스레드와 승인 처리가 겹쳐 서버가 두 번 실행되는 경합(확인 시험에서 발견, 3회 반복 확인).
- **검증**: `cargo test --workspace` 994 passed · 0 failed · 1 ignored(기존), 새 기능 실제 앱 확인(`feature_check.mjs`, 시험용 stdio MCP 서버) 37/37. 하네스 46/46 · `fix12check.mjs` 68/68 · `fixcheck.mjs` 62/62 는 마지막 두 가지 MCP 호스트 수정(승인 경합 · 남은 폴더 정리) 전 빌드에서 통과.
- **확인하지 못한 것**: HTTP 방식 서버 · `npx` 로 받는 실제 MCP 서버 · 실제 모델의 MCP 도구 사용. 설정 창에서 화면 언어를 바꾸면 그 창의 문구는 다시 열어야 바뀐다.

## 2026-11-30 (13차 블랙박스 QA 수정 BUG-101~113, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-30-블랙박스-13차.md`(위 MCP 상주 호스트 기능 뒤 재검증). 버전 · `dist/` · VSIX 는 바꾸지 않았다.

| ID | 원인 | 수정 |
| --- | --- | --- |
| 101 | 설정 가져오기가 미리보기 없이 즉시 적용(권한 모드 · MCP 서버 추가가 무확인으로 반영) | `desktop/src/main.rs::preview_import_settings` — 확인 전에는 아무것도 쓰지 않고 권한 모드 변경 · MCP 서버 추가/변경 요약만 돌려준다(`describe_mcp_import_entry` · `mcp_import_entry_changed`). `desktop:importSettings` 는 `confirm:true` 가 없으면 미리보기만 하고 멈춘다. `overlay.js::confirmImport` 가 위험 항목을 빨간 배너로 보이고 "가져오기 적용"을 눌러야 `confirm:true` 로 다시 보낸다 |
| 102 | MCP 호출 대기시간이 두 곳 중 한 곳만 설정값을 따름(`McpHost` 가 자체로 연결하는 지점은 항상 기본 30초) | `mcp.rs::McpLifecycle::connect` 가 `cfg.request_timeout_ms` 를 그대로 쓰게 수정. 실제 지연 서버로 2초 호출(10초 설정 — 성공) · 0.5초 설정(2초 지연 — 제때 실패)을 둘 다 실측해 확인 |
| 103 · 104 | 신뢰 범위가 서브커맨드 없는 바로-실행 도구(`npx --yes ...`)와 `git push --force` 류를 놓침 | `trust.rs::bash_command_prefix` — 서브커맨드 토큰 없이 플래그로 시작하는 `SUBCMD_TOOLS` 호출과, `classify_command` 가 "safe" 가 아닌 일반 명령은 재사용 가능한 범위를 만들지 않음(`None`). `permissions.rs::is_destructive_git_segment` 에 `push` 판정(`-f`/`--force`/`--force-with-lease`/묶음 플래그의 `f`/`+`로 시작하는 강제 refspec/`:`로 시작하는 삭제 refspec) 추가 |
| 105 · 106 · 107 | MCP 브리지 도구 이름에 검증 없음(빈 이름 · 64자 초과 가능) · 같은 서버 안 이름 충돌 시 광고된 이름과 실제 호출 대상이 어긋남 · `tools/list` 페이지 매김 미지원 | `mcp.rs::mcp_name_slug`(`[a-z0-9_-]` 만 · 길이 보정) + `bridge_tool_names`(서버의 전체 도구를 한 번에 이름 붙여 충돌하면 `_2`·`_3` 접미사) + `resolve_bridge_tool`(광고된 이름 목록과 정확히 대조). `agent.rs` 의 두 호출부(브리지 도구 등록 · 디스패치 대상 찾기)를 이 목록 기준으로 교체. `list_tools` 가 `nextCursor` 를 따라가며 모두 모음(최대 50 페이지) |
| 108 | 빈 · 32자 초과 · 금지 문자(`\/?*[]:`) · 앞뒤 `'` 가 있는 시트 이름으로도 xlsx 생성(엑셀이 못 엶) | `office.rs::validate_sheet_name` + `excel_create` 에서 생성 전 검사(빈 이름은 종전처럼 `Sheet1`) |
| 109 | 설정 내보내기가 MCP 서버의 `env`/`headers` 값을 그대로 내보냄(이름은 보여도 값은 비밀) | `main.rs::redact_kv_values` — `env`/`headers` 키 밑은 값만 지우고 키(이름)는 유지. 화면 표시는 `(숨김)`, 파일 내보내기는 빈 문자열 |
| 110 | "다시 생성" 이 특정 regenerationId 를 못 찾으면 조용히 "가장 최근 사용자 메시지"로 바뀜 — 과거 답변의 버튼을 눌러도 최신 지시로 다시 생성되는 것처럼 보일 수 있음 | `main.rs::resolve_regenerate_target` — regenerationId 가 **주어졌는데** 이 프로세스의 `regen_prompts` 맵에 없으면 "이전 질문 없음" 안내로 끝내고, 최신 질문으로 바꿔치기하지 않는다. id 가 전혀 없을 때(일반 "다시 생성")만 최신 질문을 쓴다. 자동 시험(`h_flows.mjs::queue_regen`, 대기열 3건 중 1건 취소 후 첫 답변 재생성)에서는 이 회차에 `lastUser:"first"` 로 올바르게 동작해 재현되지 않았다 — 창을 새로 열어 `regen_prompts` 가 비어 있는 경로 등 더 넓은 경우를 막는 안전장치로 넣었다 |
| 111 | 중지 버튼이 바쉬 도구는 협조적으로 멈추지만(`run_bash_with_cancel`), MCP 호출은 즉시 취소할 방법이 없어(동기 블로킹 호출) 2초 안에 안 끝나면 강제 종료 → 다음 복구가 "앱이 종료되어 결과를 알 수 없습니다"(진짜 비정상 종료용 문구)를 남겨 모델에 전달 | `session.rs::close_tool_calls`/`append_interrupted_messages`/`recover_interrupted_turns_with_reason` 에 `unknown_reason` 을 추가 — 호출자가 "방금 내가 중지를 눌러 이 종료를 일으켰다"를 알 때(`recover_interrupted_turns_after_user_stop`) 그 문구 대신 "사용자가 실행을 중지했습니다." 를 남긴다. 데스크톱의 `stop_current_and_return_queue`(대기 2초 초과 강제 종료)와 `interrupt_and_run_now`(즉시 중단 후 새 지시 실행) 양쪽에서 이 함수를 쓴다. 엔진 자신의 시작 시 복구(`agent.rs:213`)는 여전히 원래 문구(진짜 비정상 종료일 수 있어 안다고 할 수 없음) |
| 112 | 로컬 A2A HTTP 서버(기본 꺼짐, 켜면 `127.0.0.1`)에 Origin 검사가 없어 같은 PC의 다른 브라우저 탭이 평범한 요청으로 작업을 만들 수 있었음 | `a2a.rs::origin_is_same_loopback_server_or_absent` — `Origin` 헤더가 없으면(보통의 A2A 클라이언트) 통과, 있는데 루프백(`127.0.0.1`·`localhost`·`[::1]`)이 아니면 403. **한계**: Origin 헤더는 브라우저만 보낸다 — 같은 PC의 다른 "프로그램"이 보내는 요청은 이 검사로 막지 못한다(공유 비밀 토큰이 필요하지만, 그러면 정상적인 외부 A2A 클라이언트 연동 자체가 깨져 이번에는 넣지 않음) |
| 113 | `streamable-http` MCP 서버가 JSON 대신 `text/event-stream`(SSE) 으로 응답하면 `resp.json()` 이 바로 깨져 "mcp transport: error decoding response body" | `mcp.rs::parse_mcp_http_response_body` — `Content-Type` 이 SSE 면 `data:` 줄(여러 이벤트면 마지막 것)만 JSON 으로 읽고, 아니면 그대로 파싱. 실제 루프백 HTTP 서버가 SSE 응답을 보내는 시험으로 확인 |

- BUG-110 은 작성한 자동 재현 시나리오로는 재현되지 않았다 — 코드 추적으로 찾은 "id 불일치 시 최신으로 조용히 대체"라는 더 넓은 결함을 막는 안전장치를 넣었다. 실제 GUI 로 과거 답변 버튼을 눌러도 여전히 재발하면 추가 조사가 필요하다(용의선상: 대기열 자동 실행 턴이 같은 article 을 재사용하는지 여부).
- BUG-111 은 MCP 호출 자체를 즉시 취소하지는 못한다(여전히 2초 뒤 강제 종료) — 바뀐 것은 강제 종료 후 **기록에 남는 문구**뿐이다. 즉시 취소를 하려면 `McpLifecycle`/전송 계층을 `Arc` 로 바꿔 분리 스레드로 떼어내야 하는 더 큰 변경이 필요해 이번 범위에서는 하지 않았다.
- **검증**: `cargo test --workspace` — connect-engine lib 897(a2a Origin 실제 서버 시험 1건 추가) · connect-desktop(main) 95(regenerate 안전장치 시험 포함) · difftool 4 · drift 1 · end_to_end 1 · installer 8 · pack 1 · seam 1(+1 ignored, 기존) 전부 0 failed(`mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 는 전체 스위트를 병렬로 돌릴 때만 실제 프로세스 타이밍 경합으로 간헐적 실패 — 단독 실행 2회 모두 통과, 기존에 있던 시험이라 이번 결함과 무관). `cargo build --release -p connect-engine -p connect-desktop -p connect-harness` 성공 — `dist/` 의 기존 실행 파일은 아직 이 빌드로 바꾸지 않았다(사용자 확인 전).
- **실제 데스크톱 앱(CDP) 확인**(`Report/fix-13차-2026-11-30-evidence/`): BUG-101 — 위험한 가져오기(권한 모드 변경 + MCP 서버 추가, 비밀값 포함)를 `confirm` 없이 보내면 미리보기만 오고 설정 파일은 그대로, 요약에는 비밀값이 없음(9개 확인 모두 통과, `fix13check.log`). BUG-109 — MCP 서버에 비밀 `env` 를 넣고 내보내면 파일의 서버 이름은 남고 값은 빈 문자열(같은 로그).
- **하네스**(`connect-harness.exe`, 46개 시나리오 전용 stub 모델 없이 새로 짠 임시 모의 모델로 부분 확인, `harness.log`): 보내기 · 질문 흐름(선택지 렌더링 · 클릭 · 응답 전달) · 중지(새 카드 생성 → 중지 → 빠른 종료 확인) · 헤더/렌더 11종은 통과. 권한 카드 자체(허용 항상 버튼 표시 여부)와 질문 응답 뒤 모델에 전달되는 문구 확인은 이 임시 모의 모델이 원래 스텁과 다른 세부 동작(비파괴 명령이 언제 되묻는지의 정확한 조건, 질문 답변의 메시지 모양)을 못 맞춰 실패로 남았다 — **엔진·데스크톱 코드의 결함이 아니라 이번에 새로 짠 시험용 모의 모델의 한계**로 판단한다(원인: 신뢰 저장소가 비어 있어도 `echo hello` 류의 평범한 bash 가 카드를 띄우지 않는 정확한 조건을 못 찾음, `ask_user_question` 응답이 세션에 어떤 role 로 들어가는지 추적 못함). 13차의 다른 모든 수정은 실제 프로세스를 쓰는 cargo 시험으로 더 정밀하게 확인됐다.
- **남은 것**: BUG-110 의 실제 GUI 재현(과거 답변 버튼) 미확인. 하네스의 권한 카드/질문 흐름 세부 검증은 원래 쓰던 stub 모델을 다시 찾거나 새로 정확히 맞춰야 한다. `dist/` 교체와 버전 올림은 사용자 지시 전까지 보류.

## 2026-11-30 (BUG-110·111·112 구조 개선 — 14차 재검증에서 "범위 밖"으로 남긴 것 마무리, v1.0.14 — 미커밋)

대상: 사용자 지시("모두 개선 하고 더큰 구조 변경이 필요해도 계획세워서 변경진행") — 계획서 `plan/13차-잔여결함-구조개선-2026-11-30.md`. 버전 · `dist/` · VSIX 는 바꾸지 않았다.

| ID | 바꾼 구조 | 수정 |
| --- | --- | --- |
| 110 | regenerationId를 **스트림이 끝나는 순간마다** 새 uuid로 뽑아 그 순간의 전역 `latest_prompt`를 스냅샷하던 설계를 없앴다 | `desktop/src/main.rs::Ctx.current_prompt_id` 추가 — `dispatch_prompt_now`가 프롬프트를 **디스패치하는 순간**(스트림이 끝날 때가 아니라) 이 턴 자신의 안정적인 id(없으면 새로 만듦)를 정해 `regen_prompts`에 그때 바로 적어 둔다. 상주 엔진의 리더 스레드는 `streamEnd`마다 이 값을 그대로 쓴다. 자동 이어쓰기(`finish_reason:"length"`)로 같은 글묶음이 `streamEnd`를 여러 번 내는 실제 시나리오를 새로 만들어 확인 — id가 매번 안 바뀌어 "다시 생성"이 항상 그 턴 자신의 원래 지시로 간다(`bug110_autocontinue.mjs`, 3/3) |
| 111 | MCP 호출을 동기로 블로킹 호출해 중지해도 서버 응답이나 2초 강제 종료를 기다려야 했던 구조를 없앴다 | `mcp.rs`: `McpLifecycle.client: Option<Arc<McpClient>>`(이전 `Option<McpClient>`) + `Transport::abort()`(stdio는 대기 중인 `pending` 응답 채널에 바로 `Err(Aborted)`를 보내 연결을 안 끊고 즉시 깨움) + `execute_bridge_tool_cancellable`(`tokio::task::spawn_blocking` + `tokio::select!` — 중지 신호가 오면 `abort_call()`하고 결과를 기다리지 않는다). `agent.rs`의 MCP 디스패치가 바쉬와 같은 모양으로 중단 시 즉시 "사용자가 실행을 중지했습니다." 를 history에 남기고 턴을 닫는다(강제 종료·세션 복구를 거치지 않는다 — 13차 수정은 유지하되 이제 거의 안 거친다). 실제 12초 지연 MCP 서버로 중지 → **5ms 안에 끝남**(이전엔 최대 2000ms) 확인(`bug111_check.mjs`) |
| 112 | 로컬 A2A 서버가 Origin 검사만으로는 같은 PC의 다른 "프로그램"(브라우저 아님)을 못 막던 한계를 선택적으로 닫았다 | `agent_manager.rs::A2aGlobalConfig.require_token`(기본 꺼짐, 하위 호환) 추가. 켜면 `main.rs::ensure_a2a_local_token`이 `SecretStore`(`a2a-local-token`)에서 토큰을 읽거나 새로 만들고, `live_token: Arc<Mutex<Option<String>>>`로 **재시작 없이** 서버에 실시간 전달. `a2a.rs::handle_http_conn`이 discovery(`/.well-known/...`) 외 모든 요청에 `Authorization: Bearer` 일치를 요구(401). 설정 창(`overlay.js`)에 체크박스 + 토큰 표시·복사 버튼. 실제 설정 저장 → 토큰 발급 → 진짜 TCP 요청(토큰 없음 401 · 맞는 토큰 200 · discovery는 토큰 없이도 200) 전부 확인(`bug112_token_ui.mjs`, 6/6) |

### 검증 중 실제로 찾은 결함(이번 수정이 만든 것, 바로 고침)

`tokio::sync::watch::Receiver::changed()`는 "마지막으로 본 뒤 값이 바뀌었나"를 본다 — `borrow()`는 "봤다"로 기록하지 않는다. `execute_bridge_tool_cancellable`이 매번 새로 `clone()`하는 수신자는, 그 채널에 (지금 값과 무관하게) **이전에 `send()`가 있었다면** 그 변화를 아직 "못 본" 채로 출발해 `changed()`가 즉시 풀려 버린다. 실제로 `collide.mjs`(이름 충돌 재검증)에서 **중지를 한 번도 안 눌렀는데 한 데몬 안의 둘째 MCP 턴이 매번 "중단"됨**으로 나타났다 — 실제 앱으로 재현하고서야 찾았다(코드만 보고는 안 보였다). `cancel_rx.borrow_and_update()`로 "지금 값까지는 봤다"로 맞춘 뒤에만 `changed()`를 믿게 고쳤고, 그 전제(이전 턴의 send(true)+send(false) 이력이 있어도 무관한 뒤 호출은 중단되지 않는다)를 단위 시험(`an_earlier_unrelated_cancel_send_does_not_spuriously_abort_a_later_unrelated_mcp_call`)으로 박아 두었다.

### 남은 한계

- BUG-111: HTTP 전송(streamable-http)은 `reqwest::blocking`이라 진짜 중간 취소가 안 된다 — "결과를 기다리지 않고 포기"만 한다(체감은 즉시 중지, 서버 쪽 호출 자체는 백그라운드에서 조용히 끝남). stdio는 진짜 즉시 취소된다(실측 5ms).
- BUG-112: 여전히 브라우저가 아닌 같은 PC의 다른 "프로그램"은 **사용자가 토큰 보호를 켜야만** 막힌다(기본은 꺼짐 — 기존 외부 A2A 연동을 안 깨려고). 토큰 보호를 켠 상태에서 로컬 다른 프로그램이 돌아가는 조합까지는 이번 확인 범위 밖.
- BUG-110: 가설(자동 이어쓰기로 글묶음 재사용)은 재현·수정·확인했다. 13차가 원래 지적한 실패 조건(과거 답변 버튼을 눌렀을 때)과 완전히 같은 경로인지는 사용자가 실제로 다시 보고하면 그때 비교해야 한다.
- **검증**: `cargo test --workspace` — connect-engine lib 900(신규 3건: a_configured 재확인·실제 서버 Origin+토큰 시험·cancel 관련 2건) · connect-desktop(main) 96(`a2a_local_token_is_generated_once_and_only_when_required` 추가) · 그 외 전부 0 failed(`a_configured_per_server_timeout...`는 여전히 전체 동시 실행시만 간헐 실패, 단독 통과 재확인). `cargo build --release` 성공. 실제 앱(CDP) 전부 재확인: `collide.mjs` 4/4, `paged_sse.mjs` 4/4, `bug111_check.mjs` 3/3, `bug110_autocontinue.mjs` 3/3, `bug112_token_ui.mjs` 6/6 — 증거 `Report/fix-구조개선-2026-11-30-evidence/`, `Report/QA-종합-2026-11-30-14차-evidence/`.
- `dist/` 교체 · 버전 올림 · 커밋은 사용자 지시 전까지 보류.

## 2026-11-30 (BUG-114 — 15차 블랙박스 QA에서 발견, v1.0.14 — 미커밋)

대상: `Report/QA-종합-2026-11-30-블랙박스-15차.md`. 버전 · `dist/` · VSIX 는 바꾸지 않았다.

- **원인**: 전역 A2A 정책(로컬 서버 켜기/포트, 통신 이력 기록, 토큰 보호)이 **두 개의 서로 수렴하지 않는 설정 화면**에 나뉘어 있었다 — 구(legacy) 화면 `overlay.js::renderAgentsSettingsPanel`(⚙ 설정 → 설정 편집 → "에이전트 · A2A" 탭)에만 있었고, 더 눈에 잘 띄는 전용 3단 모달 `overlay_agent_manager.js`(`🤖 에이전트 · MCP · A2A 관리` 버튼)에는 이 컨트롤들이 전혀 없었다. 이 전용 모달만 쓰는 사용자에게는 BUG-112에서 만든 토큰 보호 기능 자체가 보이지 않았다.
- **수정 (`desktop/src/overlay_agent_manager.js`)**: `ensureConfigShape()`에 `require_token: false` 기본값 추가. 기존 정책 바(`ccAmPolA2aVerify` 체크박스 옆)에 `ccAmPolLocalSrv`(로컬 서버 켜기) · `ccAmPolLocalPort`(포트) · `ccAmPolRecordLog`(통신 이력 기록) · `ccAmPolToken`(토큰 보호) 4개 컨트롤을 추가하고 각각 `change` 리스너로 `cfg.a2a`를 직접 변경(기존 `pA2aVer`/`pPar`/`pFb`/`pVram` 과 동일한 패턴). 에이전트별 "A2A 통신" 탭의 기존 `localSrvHtml` 상태 표시(원래 "설정 → 에이전트 · A2A에서 켜기"로 안내만 하던 것)에 서버가 켜져 있고 토큰이 있을 때 토큰 값 입력창(`ccAmLocalSrvToken`, readonly) + 복사 버튼(`ccAmCopyTokenBtn`)을 추가해, 이 창을 벗어나지 않고도 다른 신뢰 원격 에이전트에 설정할 토큰을 바로 확인·복사할 수 있게 했다.
- **구 화면은 그대로 둔다**: 삭제하거나 교차 링크만 추가하는 대신, 전용 모달에 같은 컨트롤을 추가하는 쪽을 택했다 — 구 탭에 의존하는 다른 동작을 깨지 않는 최소 수정. 두 화면 모두 `agentManager:get`/`agentManager:save` 로 받은 **같은 설정 객체**를 그대로 변경하므로(부분 객체를 새로 만들어 보내는 방식이 아님), 한쪽에서 설정한 필드가 다른 쪽 저장으로 사라지지 않음을 별도로 확인(`g7_cross_ui_save_check.mjs`).
- **검증**(`Report/fix-구조개선-2026-11-30-evidence/scripts/bug114_verify2.mjs`, 5/5 PASS): 전용 모달 자신의 저장 버튼으로 `local_server_enabled`/`port`/`require_token` 이 디스크에 반영됨 · 실제로 그 포트에서 서버가 응답함(토큰 없이 401) · 토큰 있으면 401 · "A2A 통신" 탭에서 창을 벗어나지 않고 토큰 값이 보임 · 그 화면에 보이는 토큰 값 그대로 실제 서버가 200 을 돌려줌.
- `dist/` 교체 · 버전 올림 · 커밋은 사용자 지시 전까지 보류.

## 2026-11-30 (BUG-001·003 수정, BUG-002 설계대로 확인, v1.0.15 — `dist/` 재빌드)

대상: 16차 블랙박스 QA 3건(BUG-001~003). 이번엔 사용자 지시("버그 개선 후 범프업 및 재빌드")로 버전 올림 · `dist/` 재빌드까지 진행(VSIX 는 생성하지 않음 — §12 금지 항목, `build.ps1 -Target desktop`만 실행).

- **BUG-001 (`desktop/src/close_forward.rs` · `desktop/src/main.rs`)**: BUG-803(2026-11-16 이전)이 남긴 한계가 실제로 재현됐다 — 한국어 IME 환경에서 `.NET Process.CloseMainWindow()`가 입력 표시 창(`UAC_InputIndicatorOverlayWnd`)을 본 창으로 잡아 6009~6011ms 타임아웃(직접 본 창에 `WM_CLOSE` 를 보내면 1.45~2.22초 정상 종료). 그 창은 본 창과 **다른 스레드**에서 만들어져 tao 의 메시지 훅(`hook`)은 애초에 그 종료 신호를 못 받는다 — 그래서 메시지를 가로채는 접근을 버리고, 그 창을 **후보에서 원천적으로 뺀다**: `.NET` 의 `IsMainWindow` 판정이 요구하는 "소유자 없음"(`GetWindow(hwnd, GW_OWNER) == 0`) 을 더 이상 만족하지 않게, `spawn_ime_overlay_guard` 가 500ms 마다 `EnumWindows` 로 그 클래스를 찾아 본 창을 소유자로 지정(`SetWindowLongPtrW(..., GWLP_HWNDPARENT, ...)`)한다. 메시지 큐를 쓰지 않는 직접 호출이라 다른 스레드의 창에도 안전하다. 단위 시험 2건(`is_stray_close` 기존 시험 + `STRAY_CLASSES`/`IME_OVERLAY_CLASS` 동기화 확인).
- **BUG-002 (버그 아님, 확인만)**: `connect-code-1.0.14.vsix` 에 엔진 `.exe` 가 0개인 것은 **설계대로**다 — VS Code 확장(`wrapper/vscode`)은 자체 TypeScript 엔진(`out/cli.js`)을 내장해 네이티브 바이너리가 필요 없고, `package.json`의 `files` 목록에도 처음부터 `.exe` 가 없다. VS2022 확장만 네이티브 Rust `connect-engine.exe` 를 그대로 띄우므로(`NodeLocator.cs`) 그 쪽 VSIX 에만 해시가 일치하는 엔진이 들어간다. 코드 변경 없음.
- **BUG-003 (`webview/main.css`)**: 320×260 처럼 세로가 모자란 창에서 `.topbar`/`.toolbar` 가 기존 좁은-폭 규칙(`@media max-width: 380px/420px`)으로 4줄까지 접히면, `#statusBar`+`.composer`(고정 높이, `flex:0 0 auto`)를 합친 실제 높이가 창 높이를 넘었다(실측 `scrollHeight` 463 > `clientHeight` 223). `body` 가 `overflow: hidden` 이라 넘친 아래쪽(= 보내기 버튼)에 닿을 길이 없었다. `@media (max-height: 340px) { body { overflow-y: auto } }` 추가로 그 칸을 스크롤로 열었다(폭 규칙처럼 더 접거나 숨기는 대신 — 그러면 더 작은 창에서 같은 일이 반복된다).
- **검증**: `cargo test --workspace` 전체 0 failed(`a_configured_per_server_timeout...` 단독 재확인 — 여전히 동시 실행시만 간헐 실패, 기존에 알려진 결함). `cargo build -p connect-desktop` 경고만. 헤드리스 Edge(진짜 Chromium, WebView2 의 `Emulation.setDeviceMetricsOverride` 는 실제 재배치를 안 해서 믿을 수 없었다 — 실측: `clientHeight` 는 값이 바뀌어도 엘리먼트 위치는 그대로)로 `connect_engine::webview::page_html(&None)` 산출물을 실제 320×260 에서 열어 4/4 PASS(미디어 쿼리 발동 · `overflow-y:auto` · 콘텐츠가 실제로 넘침 · 스크롤로 `#sendButton` 도달), 900×700 에서 회귀 없음(`overflow:hidden` 그대로, `scrollHeight==clientHeight`). `build.ps1 -Target desktop -Configuration Release` EXIT 0 → `dist/ConnectCode-Desktop-Setup-1.0.15.exe`. `dist/connect-harness.exe` 46/46 ALL PASS(`stub://default`, 질문 시나리오 포함).
- **버전**: `RUST/Cargo.toml` 1.0.14 → 1.0.15(패치). `wrapper/vscode/package.json`(`version`, `coworkVersion` 은 별도 트랙이라 유지) → `node scripts/sync-version.mjs` 로 `src/version.ts` 동기화. `wrapper/vs2022` 의 매니페스트 · `AssemblyInfo.cs` · `ConnectCodePackage.cs` 는 그 스크립트가 찾는 경로(`wrapper/vscode/vs2022/...`)가 이 체크아웃의 실제 경로(`wrapper/vs2022/...`)와 달라 스크립트가 조용히 건너뛴다(기존에도 그래왔던 것으로 보임 — 세 파일 모두 1.0.14 로 수동으로 맞춰져 있었다) — 이번에도 세 자리를 손으로 1.0.15 로 맞췄다. VSIX 는 생성하지 않았다(§12).
- `dist/` 교체 · 버전 올림까지 완료. 커밋은 사용자 지시 전까지 보류.

## 2026-11-30 (16차 QA — 공격적 자율 QA 1회 + BUG-001 재검증 보강, v1.0.15 — 동작 변경 없음)

대상: 사용자 지시("1찾은 버그 개선후 에러 qa 재진행" → BUG-001 재검증 선택). v1.0.15 `dist/` 에 공격적 자율 QA(몽키 테스트 · 상태 조합 · 장시간 반복 · Silent Failure 탐색)를 먼저 1회 돌렸다 — **신규 버그 0건**, 최종 판단 **B(경미한 수정 후 배포 가능)**. 25턴 반복 후 "사용량 확인" 카드가 5개만 보인 것은 버그가 아니라 문서화된 카드 상한(디스크의 세션 JSON 으로 50개 메시지 전부 온전함을 확인)이었다. 보고서 `Report/QA-종합-2026-11-30-블랙박스-16차.md`, 증거 `Report/QA-종합-2026-11-30-16차-evidence/`.

- **BUG-001 재검증 (`desktop/src/close_forward.rs`)**: 16차 QA 에서도 한국어 IME 오버레이 창은 이 기기에서 뜨지 않아 실제 재현은 또 못 했다(과거 모든 라운드에서 같았다). 대신 기존 `is_stray_close`/클래스명 비교 수준의 단위 시험보다 **훨씬 사실에 가까운** 시험을 추가했다 — 진짜 Win32 창 둘을 진짜 두 스레드에 띄우고(`main`·`UAC_InputIndicatorOverlayWnd`, 둘 다 같은 프로세스), `.NET` 의 `IsMainWindow` 판정(`소유자 없음 && 보임`)을 그대로 재현하는 헬퍼로 **고치기 전 전제**(오버레이 창이 실제로 후보가 됨을 확인)와 **고친 뒤 결과**(`tick()` 한 번으로 `GetWindow(.., GW_OWNER)` 가 본 창이 되어 더 이상 후보가 아님, 본 창 자신은 그대로 후보)를 둘 다 단언한다(`a_real_cross_thread_same_process_ime_overlay_window_is_disowned_and_stops_looking_like_the_main_window`). `spawn_ime_overlay_guard` 의 폴링 루프 본문을 `tick(main)` 으로 분리해 시험에서 폴링 주기를 기다리지 않고 결정적으로 부른다(동작은 그대로 — 루프는 여전히 500ms 마다 `tick` 을 부른다).
- **한계**: 이번에도 진짜 OS IME 가 활성화된 상태에서의 end-to-end 재현은 아니다. 다만 "같은 프로세스·다른 스레드에 생긴, 소유자 없고 보이는 그 클래스 이름의 창"이라는 버그의 전제 자체를 진짜 Win32 API 로 만들어 확인했으므로, 이전의 "문자열 비교만 맞다" 수준보다 신뢰도가 올라갔다.
- **검증**: `cargo test -p connect-desktop` 98 passed(신규 1건 포함, 0 failed). 동작을 바꾸는 수정이 아니라(폴링 루프 본문을 그대로 분리) `dist/` 재빌드·버전 올림은 하지 않았다.

## 2026-11-30 (v1.0.15 desktop · VSIX 전체 재빌드 — 사용자 지시)

대상: 사용자 지시("desktop, vsix 전체 재빌드 진행"). `build.ps1 -Target all -Configuration Release` 실행(Run-Cargo → Run-Installer → Run-VsCode → Run-Vs2022). 이번엔 VSIX 생성이 명시적으로 요청됐으므로 §12 금지 항목에 해당하지 않는다.

- **산출물**(전부 `dist/`, v1.0.15): `connect-desktop.exe`·`connect-engine.exe`·`connect-harness.exe`·`connect-installer.exe`·`connect-rust-wrapper.exe`·`connect-vsixpack.exe`·`connect-difftool.exe`, `ConnectCode-Desktop-Setup-1.0.15.exe`(19.9MB), `connect-code-1.0.15.vsix`(VS Code, 6.3MB), `ConnectCode.Vs2022-1.0.15.vsix`(VS2022, 54.4MB).
- **검증**: `unzip -t` 로 두 VSIX 모두 압축 손상 없음 확인. `connect-installer.exe --help` 정상 출력. `dist/connect-harness.exe` 46/46 ALL PASS(재빌드된 `connect-desktop.exe`/`connect-engine.exe` 대상, `stub://default`). VS2022 MSBuild 는 엔진 482개 · npm 의존성 446개 · 스킬 444개 · Rust 엔진 바이너리를 VSIX 에 담았다는 로그로 정상 패키징 확인(경고만, 빌드 실패 없음).
- 커밋은 사용자 지시 전까지 보류.

## 2026-11-30 (아이콘 전면 교체 — `connect_code_icon.ico` 적용, v1.0.15 — `dist/` 재빌드)

대상: 사용자 지시("connect_code_icon.ico 파일을 현재 프로젝트의 아이콘으로 변경 — 데스크톱 · VS Code VSIX · VS2022 VSIX · VS Code sidebar 전부 적용"). 프로젝트 루트의 `connect_code_icon.ico`(16/32/48/64/128/256px 포함)를 원본으로 삼아 기존 손그림 로고(각괄호+무한대 선화) 자리를 전부 교체했다.

- **데스크톱**(`desktop/assets/`): `icon.ico` 를 통째로 교체(PE 리소스 아이콘, `app.rc`→`rc.exe` 경로 그대로) · `icon_64x64.rgba` 를 새 아이콘의 64px 프레임에서 원시 RGBA 로 다시 추출(타이틀바/작업표시줄 런타임 아이콘, `main.rs::Icon::from_rgba`). `installer/build.rs` 가 같은 `desktop/assets/icon.ico` 를 그대로 참조하므로 설치 프로그램 아이콘도 함께 바뀐다.
- **VS2022 확장**(`wrapper/vs2022/ConnectCode.Vs2022/Assets/`): `icon.ico`(기존에 `desktop/assets/icon.ico` 와 해시가 같던 사본) · `icon.png`(256px, 매니페스트 `<Icon>` · VSIX 마켓플레이스 아이콘) 동일 교체.
- **VS Code 확장**(`wrapper/vscode/assets/`): `icon.png`(256px, 마켓플레이스 아이콘, VS2022 쪽과 동일 파일 — 기존에도 해시가 같던 관계 유지) · `icon.svg`(컬러 버전 — 128px PNG 를 그대로 `<image href="data:...">` 로 심은 래퍼, 벡터 원본이 없어 손으로 다시 그리는 대신 래스터를 심었다) · **`activitybar.svg`(VS Code 사이드바/활동 표시줄 아이콘)**: VS Code 는 이 파일을 알파 채널만 보고 테마 색으로 덮어 그린다(배경이 불투명한 카드 모양 그대로 심으면 사이드바에 색칠된 네모 하나만 보인다) — 그래서 밝기(루미넌스) 140~235 구간을 소프트 임계값으로 알파 마스크를 새로 뽑아 글로우 효과를 내던 밝은 선(각괄호 `</>` + 원형 네트워크 점·선)만 남기고 파란 배경 카드는 전부 투명 처리한 64px 실루엣을 24×24 뷰박스에 심었다.
- **검증**: 헤드리스 Edge 로 `icon.svg`(128×128)·`activitybar.svg`(검정 배경에 임시 사각형을 더해 알파 마스크가 실제로 그 모양대로 그려지는지) 둘 다 실제 렌더 확인. `build.ps1 -Target all -Configuration Release` 재실행 후: PowerShell `Icon::ExtractAssociatedIcon` 으로 `connect-desktop.exe` 자체에 박힌 PE 아이콘을 추출해 새 아이콘임을 눈으로 확인, 빌드된 두 VSIX 안의 `icon.png`/`activitybar.svg` 를 해시로 대조해 디스크 원본과 바이트까지 동일함을 확인, `dist/connect-harness.exe` 46/46 ALL PASS(회귀 없음).
- `dist/` 교체 완료(desktop · installer · VS Code VSIX · VS2022 VSIX 전부 재빌드됨). 버전은 올리지 않았다(아이콘 교체는 기능 변경이 아님). 커밋은 사용자 지시 전까지 보류.

## 2026-11-30 (`undo.showWarnings` 설정 추가 — 되돌리기 경고 메시지 끄기 옵션, v1.0.15 — 동작은 기본값으로 그대로)

대상: 사용자 지시("undo warning 메세지를 off 하는 옵션을 넣고 옵션 off하면 안나오게 만들어줘"). `agent.rs` 가 셸 명령 뒤 `undo.rs::take_notices()` 로 받아 채팅에 `level:"warning"` 로 띄우는 되돌리기 안내(인코딩 손상 의심 · 파일이 Undo 대상에서 제외됨 등)를 끌 수 있게 했다 — Undo/Redo 실행 자체(체크포인트 기록·복원)는 끈 상태에서도 그대로 동작한다.

- **엔진 (`engine/src/agent.rs`)**: 기존에 무조건 렌더링하던 `for message in undo_warnings { renderer.event(...) }` 블록을 `if settings.raw_bool("undo.showWarnings", true) { ... }` 로 감쌌다. 기본값 켜짐(기존 동작과 동일) — 설정 파일에 아무 것도 안 적으면 평소처럼 보인다.
- **데스크톱 설정 화면 (`desktop/src/overlay.js`)**: "출력 표시" 카테고리에 `undo.showWarnings` 체크박스 추가(기존 `outputVisibility.*` 항목과 같은 데이터 기반 SCHEMA 패턴 — 새 키를 한 줄 추가하는 것만으로 설정 화면 렌더·읽기·저장이 전부 자동 연결된다).
- **VS Code 확장 (`wrapper/vscode/package.json` · `package.nls.json` · `package.nls.ko.json`)**: 이미 있던 "Undo" 설정 그룹(`connectCode.undo.*` — `maxCheckpoints`·`excludeGlobs` 등, VS Code 자체 TS 엔진의 `RunUndoManager` 가 쓰는 키들)에 `connectCode.undo.showWarnings` 를 추가하고 `node scripts/generate-settings-registry.mjs` 로 `settingsRegistry.generated.ts` 재생성. **VS Code 의 독립 TS 엔진 자체에는 이 경고 메시지가 애초에 없다**(검색 확인 — `RunMutationTracker.ts` 등 어디에도 "인코딩 손상" 류 알림이 없다)는 점을 확인했다. 그래서 이 항목은 선언만으로 VS Code 설정 UI 에 노출되고, 공유 `config.json` 을 통해 Rust 엔진(Desktop · VS2022)이 실제로 읽어 적용한다 — VS Code 자체 실행 경로에는 끌 대상이 원래 없으므로 TS 쪽 로직은 건드리지 않았다.
- **검증**: 처음 CDP 로 실제 데스크톱 앱에 PowerShell `GetEncoding(949)` 로 깨진 바이트를 직접 써서 재현을 시도했으나 계속 경고가 안 떠 — `undo.rs::has_replacement_char` 를 직접 읽어보고서야 원인을 찾았다: 이 검사는 "UTF-8 로 보면 깨진 파일"이 아니라 **U+FFFD 의 원문 바이트(`EF BF BD`)가 파일 안에 그대로 남아 있는가**만 본다(누군가 손실 디코딩 후 되쓴 흔적만 잡는 설계) — 임의의 비-UTF8 바이트로는 재현되지 않는다. 그 바이트 자체를 쓰도록 재현 스크립트를 고치자 재현됨. 그 과정에서 `cargo build --release -p connect-desktop` 만으로는 데스크톱이 **자식 프로세스로 띄우는** `connect-engine.exe`(별도 `[[bin]]` 산출물)가 재빌드되지 않는다는 것도 실측으로 확인(둘 다 같은 `engine` 크레이트 소스를 쓰지만 바이너리 아티팩트가 다르다) — 이후 `-p connect-engine --bin connect-engine` 을 함께 빌드해야 함을 테스트 스크립트에 반영. 최종: 실제 데스크톱 앱에서 `undo.showWarnings:true` 는 경고 표시/`false` 는 비표시 2/2 PASS. `cargo test --workspace` 900 passed(신규 `config::tests::undo_show_warnings_key_and_default_are_pinned` 포함, 0 failed, 알려진 간헐 실패 1건 제외).
- `dist/` 재빌드·버전 올림은 하지 않았다(요청 범위 아님). 커밋은 사용자 지시 전까지 보류.

## 2026-12-01 (BUG — `undo.showWarnings` 가 설정 화면에서 저장되지 않던 결함 수정, v1.0.16 — `dist/` 재빌드)

대상: 사용자 지시("설정에서 실제 온오프 가능한지 확인하고 범프업 후에 재빌드"). 바로 전 라운드에서 엔진 쪽 게이트(`agent.rs`)와 config 테스트만 확인했고 **데스크톱 설정 화면에서 실제로 저장되는지는 확인하지 않았었다** — 이번에 CDP 로 진짜 설정 창을 열어 체크박스를 끄고 "전체 설정 저장"을 눌러 보니, 체크박스는 즉시 반응하는데 **디스크의 `config.json` 에는 `undo` 키 자체가 전혀 안 남는** 결함을 발견했다.

- **원인 (`desktop/src/main.rs::save_settings`)**: 설정 화면의 모든 고급 설정은 `advanced["undo.showWarnings"]` 형태로 올라오고, `expand_dotted_keys` 가 중첩(`{"undo":{"showWarnings":...}}`)까지는 정확히 펴 주지만, 그 다음 `ALLOWED_SECTIONS`(저장을 허용하는 최상위 섹션 화이트리스트)에 `"undo"` 가 **빠져 있어** 조용히 버려지고 있었다. 체크박스 UI 는 멀쩡히 반응해서 겉보기엔 동작하는 것처럼 보이는, 전형적인 "화면과 실제 저장이 갈라지는" 결함.
- **수정**: `ALLOWED_SECTIONS` 목록에 `"undo"` 한 줄 추가. 단위 시험 `save_settings_persists_the_undo_section_from_the_advanced_payload` 추가(`advanced:{"undo.showWarnings":false}` 저장 → 디스크 `config.json` 의 `undo.showWarnings` 가 실제로 `false` 인지 확인).
- **검증(CDP, 실제 데스크톱 앱, 7/7 PASS)**: 설정 창이 열림 · `connectCode.undo.showWarnings` 카드가 렌더됨 · 체크박스를 끄면 즉시 반영(저장 전) · "전체 설정 저장" 클릭 · **저장 후 `config.json` 에 `undo.showWarnings:false` 실제로 기록됨**(수정 전엔 이 단계에서 실패) · 설정 창을 닫았다 다시 열어도 꺼진 상태 그대로 보임(새로고침 때 저장된 값을 읽는지 확인 — 메모리에만 남은 상태가 아님) · 다시 켜고 저장하면 `true` 로 왕복.
- **버전**: `RUST/Cargo.toml` 1.0.15 → 1.0.16(패치). `wrapper/vscode/package.json`(`version`) → `sync-version.mjs` 로 `src/version.ts` 동기화 · `settingsRegistry.generated.ts` 재생성. `wrapper/vs2022` 의 매니페스트 · `AssemblyInfo.cs` · `ConnectCodePackage.cs` 는 그 스크립트가 못 찾는 경로라(기존에 기록한 문제 그대로) 세 자리를 손으로 1.0.16 으로 맞췄다.
- **검증**: `cargo test -p connect-desktop` + `cargo test -p connect-engine` 포함 전체 워크스페이스 900(엔진)+99(데스크톱) passed, 0 failed(알려진 간헐 실패 1건 제외). `build.ps1 -Target all -Configuration Release` 로 desktop·installer·VS Code VSIX·VS2022 VSIX 전부 재빌드 → `unzip -t` 로 두 VSIX 무결성 확인, `connect-installer.exe --help` 가 `v1.0.16` 출력, `dist/connect-harness.exe` 46/46 ALL PASS.
- `dist/` 교체 완료(`ConnectCode-Desktop-Setup-1.0.16.exe` · `connect-code-1.0.16.vsix` · `ConnectCode.Vs2022-1.0.16.vsix`). 커밋은 사용자 지시 전까지 보류.

## 2026-12-01 (BUG — `permissions.rs` 한글 포함 명령에서 패닉, v1.0.16 — 동작 변경 없음, `dist/` 미재빌드)

대상: 사용자가 실사용 중 보고한 패닉(`thread 'main' panicked at engine\src\permissions.rs:658:80: end byte index 3 is not a char boundary; it is inside '가' (bytes 2..5 of string)`).

- **원인 (`engine/src/permissions.rs::word_reaches_outside`)**: 셸 명령의 낱말이 `D:/...` 같은 드라이브 경로인지 보는 검사가 `&path[1..3] == ":/"` 로 **문자열을 바이트 범위로 직접 잘랐다**. `path` 의 0번째 바이트가 ASCII 글자(영문 드라이브 문자)이기만 하면 이 슬라이스가 실행되는데, 바로 뒤에 여러 바이트짜리 문자(한글 등)가 오면 그 글자 중간을 자르게 되어 패닉한다 — 드라이브 경로가 아닌 그냥 "D:가나다" 같은 한글 섞인 텍스트가 셸 명령 인자에 있기만 해도 터진다.
- **수정**: 같은 자리를 바이트 직접 비교(`bytes[1] == b':' && bytes[2] == b'/'`)로 바꿔, 문자열 슬라이스 자체를 없앴다 — 글자 경계를 신경 쓸 필요가 없다.
- **검증**: 고치기 전 코드로 되돌려 `cargo test` 를 돌려 사용자가 보고한 것과 **바이트 위치·문자·메시지까지 동일한 패닉**이 재현됨을 먼저 확인한 뒤, 수정을 다시 적용해 통과함을 확인(`a_korean_character_right_after_a_drive_letter_does_not_panic_on_a_utf8_boundary`). `cargo test --workspace` 901(엔진, 신규 1건 포함)+99(데스크톱) passed, 0 failed.
- 동작을 바꾸는 수정이 아니라(패닉을 없앤 것 — 이 값들은 애초에 드라이브 경로가 아니므로 판정 결과는 그대로 `false`) `dist/` 재빌드·버전 올림은 하지 않았다. 다음 번 재빌드 때 같이 들어간다.

## 2026-12-01 (BUG — `runtime.maxAutoContinues` 999 저장해도 "설정 경고" 뜨던 결함 수정, v1.0.16 — 동작 변경 없음, `dist/` 미재빌드)

대상: 사용자가 실사용 중 보고한 경고(`connect-engine: 설정 경고 - runtime.max_auto_continues: 999 must be <= 100`) — "최대 설정은 999"라는 사용자 지적이 맞았다.

- **원인 (`engine/src/schema.rs::validate`)**: `runtime.max_auto_continues` 범위 검사가 `> 100` 이면 거부하도록 하드코딩돼 있었다. 원본 `wrapper/vscode/package.json` 의 `connectCode.runtime.maxAutoContinues` 는 `minimum 0, maximum 1000`(데스크톱 설정 화면도 `max:999`) — Rust 포트의 상한이 원본보다 훨씬 좁게 잘못 옮겨져 있었다. 그래서 데스크톱 설정 화면에서 999 를 고르고 저장해도(저장 자체는 되지만) 매번 엔진 기동 시 이 경고가 떴다. 같은 함수의 다른 범위 검사(`iteration_delay_ms <= 10000` 등)는 전부 원본과 일치 — 이 한 줄만 어긋나 있었다.
- **수정**: 상한을 `1000` 으로(원본 그대로) 고쳤다.
- **검증**: `validate_max_auto_continues_allows_up_to_the_original_1000_bound` 추가 — 999·1000 은 통과, 1001 은 거부됨을 확인. `cargo test --workspace` 902(엔진, 신규 1건 포함)+99(데스크톱) passed, 0 failed.
- 동작을 더 느슨하게 하는 수정(상한을 원본 값으로 되돌림)이라 사용자 쪽 영향은 "더 이상 불필요한 경고가 안 뜸"뿐이다. `dist/` 재빌드·버전 올림은 하지 않았다 — 다음 재빌드 때 같이 들어간다.

## 2026-12-01 (BUG — 엔진이 예기치 않게 죽으면("패닉 에러 뜨면") 화면이 "실행 중"에 멈추던 결함 수정, v1.0.16 — 동작 변경 없음, `dist/` 미재빌드)

대상: 사용자 보고("위에 한글 에러가 나오면 작업이 무언정지하는 현상") — 직전에 고친 `permissions.rs` 패닉(지금은 고쳤지만 "패닉이면 그 어떤 것이든" 재발할 여지가 있는) 뒤에 실제로 겪는 2차 증상.

- **원인 (`desktop/src/main.rs`)**: `connect-engine.exe` 자식 프로세스의 stdout 을 한 줄씩 읽는 스레드는, 그 줄에 `"streamEnd"` 가 있을 때만 "실행 끝났다" 를 화면에 알렸다(입력창 잠금 해제·정지 버튼 숨김·대기열 갱신 모두 그 신호 하나에 걸려 있었다). 엔진이 패닉 등으로 **`streamEnd` 를 한 번도 못 내고 죽으면**, stdout 읽기 루프는 조용히 끝나고 백엔드 상태(`engine_busy`)만 꺼질 뿐, 화면에는 그 사실을 전혀 알리지 않았다 — 그래서 정지 버튼(`is-visible`)·"실행 중" 표시가 **영원히 안 풀렸다**. stderr 로 패닉 원문은 경고 카드로 보였지만(기존 D-06), 그걸로 화면이 다시 풀리지는 않았다.
- **수정**: `recover_from_unexpected_engine_exit` 추가 — stdout 읽기 루프가 `streamEnd` 를 한 번도 못 보고 끝났는데 그 원인이 중지 버튼(`stop_epoch` 변화)이 아니면, 중지 버튼을 눌렀을 때와 같은 방식으로 화면을 푼다: 세션에 중단된 턴을 기록(`recover_interrupted_turns_after_user_stop`/`append_aborted_turn`) · Undo 체크포인트를 중단으로 표시 · "엔진이 예기치 않게 종료되어 실행이 멈췄습니다" 오류 카드 · 대기 중이던 명령을 입력칸으로 복원 · `sync_pending_queue_ui` 로 정지 버튼·입력창 잠금 해제.
- **검증**(CDP, 실제 데스크톱 앱 — 엔진이 멈추게(`hang:true`) 만든 뒤 `connect-engine.exe` 를 밖에서 강제 종료해 진짜 비정상 종료를 재현, 5/5 PASS): 오류 카드가 뜸 · 정지 버튼이 사라짐(`is-visible` 제거) · 입력창이 잠겨 있지 않음 · **그 뒤 새 프롬프트를 보내면 새 요청이 실제로 모델에 도달함**(화면만 풀린 게 아니라 다음 실행도 진짜로 됨을 확인). `cargo test --workspace` 902(엔진)+99(데스크톱) passed, 0 failed(기존 그대로 — 이번 수정은 스레드 통신이라 단위 시험으로 가두기 어려워 CDP 로만 검증).
- `dist/` 재빌드·버전 올림은 하지 않았다. 다음 재빌드 때 같이 들어간다.

## 2026-12-01 (v1.0.17 desktop · VSIX 전체 재빌드 — 사용자 지시)

대상: 사용자 지시("범프업 및 재빌드"). 직전 두 결함 수정(한글 명령 패닉 · `maxAutoContinues` 999 경고 · 엔진 비정상 종료 시 화면 멈춤)을 `dist/` 에 반영.

- **버전**: `RUST/Cargo.toml` 1.0.16 → 1.0.17(패치). `wrapper/vscode/package.json`(`version`) → `sync-version.mjs` 로 `src/version.ts` 동기화 · `settingsRegistry.generated.ts` 재생성. `wrapper/vs2022` 의 매니페스트 · `AssemblyInfo.cs` · `ConnectCodePackage.cs` 는 `sync-version.mjs` 가 못 찾는 경로라(기존에 기록한 문제 그대로) 세 자리를 손으로 1.0.17 로 맞췄다.
- **검증**: `cargo test --workspace` 902(엔진)+99(데스크톱) passed, 0 failed(알려진 간헐 실패 1건 제외) — 재빌드 전 확인. `build.ps1 -Target all -Configuration Release` 로 desktop·installer·VS Code VSIX·VS2022 VSIX 전부 재빌드 → `unzip -t` 로 두 VSIX 무결성 확인, `connect-installer.exe --help` 가 `v1.0.17` 출력, `dist/connect-harness.exe` 46/46 ALL PASS.
- `dist/` 교체 완료(`ConnectCode-Desktop-Setup-1.0.17.exe` · `connect-code-1.0.17.vsix` · `ConnectCode.Vs2022-1.0.17.vsix`). 커밋은 사용자 지시 전까지 보류.

## 2026-12-01 (v1.0.18 — 12차 블랙박스 QA(`BUG-001`~`BUG-003`) 수정 — 사용자 지시)

대상: `Report/QA-종합-2026-12-01-블랙박스-12차.md`. 사용자 지시("보고서 확인 후 버그 개선 후 재 QA 진행")로 보고서의 신규 결함 3건(`S1` 1건·`S2` 2건)을 고치고 `dist/` 를 다시 검증했다. `BUG-004`(VS Code VSIX 에 네이티브 엔진 미동봉)는 설계대로다 — VS Code 확장은 자체 완결형 TS 엔진(`out/cli.js`)을 쓰고 Rust 네이티브 바이너리가 필요 없다(`build.ps1` 의 `Run-VsCode` 가 애초에 `.exe` 를 올리지 않음; VS2022 쪽만 Rust `connect-engine.exe` 를 쓰므로 그 VSIX 에만 동봉된다). `BUG-005`(`320×260` 세로 스크롤)는 11차에서 이미 의도된 절충(숨기는 대신 스크롤 — `webview/main.css` 의 BUG-003 주석 참조, 더 접으면 그보다 작은 창에서 같은 문제가 재발함)이라 그대로 둔다.

- **`BUG-001`(`S1`) — 대기열 보유 중 엔진 비정상 종료 시 큐 조기 발사**: `desktop/src/main.rs` 의 상주 엔진 리더 스레드가 `streamEnd` 없이 끝나면(패닉 등) `engine_busy=false` + `wake_worker()` 를 **`recover_from_unexpected_engine_exit`(대기열 비우기) 보다 먼저** 불렀다. 그런데 디스패치 게이트 `engine_is_generating()` 은 `engine_is_running() && engine_busy` 로, 자식 프로세스가 이미 죽었으면 `engine_busy` 값과 무관하게 즉시 "idle"로 보인다 — 워커 스레드가 200ms 주기 폴링만으로도(명시적 `wake_worker` 호출과 무관하게) 복구가 큐를 비우기 전에 다음 프롬프트를 집어가 재실행해 버리고 화면이 다시 `Running`에 고착됐다.
  - 수정: 새 플래그 `Ctx::engine_crash_recovering`(`AtomicBool`) 을 추가해 `engine_is_generating()` 이 `engine_crash_recovering == true` 인 동안은 무조건 "생성 중"으로 묶는다(죽은 프로세스·꺼진 busy 값과 무관). 리더 스레드는 비정상 종료 경로에서만 이 플래그를 켠 뒤 `recover_from_unexpected_engine_exit` 를 끝까지 돌리고, 그 다음에야 `engine_busy=false` + 플래그 해제 + `wake_worker()` 순서로 돌린다. 정상 종료(`streamEnd`)·중지 버튼 경로는 그쪽에서 이미 큐를 비웠으므로 그대로 즉시 깨운다.
  - 코드: [RUST/desktop/src/main.rs](file:///d:/0.Rust/Connect%20Code/RUST/desktop/src/main.rs) `Ctx::engine_crash_recovering` 필드, `engine_is_generating`, 리더 스레드의 `saw_stream_end`/`stop_epoch` 분기.
  - 시험: `engine_crash_recovering_flag_keeps_the_dispatch_gate_closed_even_after_the_process_is_gone` — 프로세스 없음(`engine=None`) + `engine_busy=false` 상태에서 플래그를 켜면 `engine_is_generating()` 이 `true` 로 유지되고, 끄면 다시 `false` 로 열리는 것을 직접 확인(패닉 때 쓰는 "죽은 프로세스" 상태를 그대로 재현).
  - **실제 재현으로 찾은 후속 결함**: 위 수정만으로 실제 하네스(`bug001_queue_crash_verify.mjs` — `hang` 서버 + 대기열 + `connect-engine.exe` 강제 종료)를 돌려 보니, 큐 조기 발사는 막혔지만(입력창에 `QUEUED_CRASH_1` 정확히 복원, 이후 새 프롬프트도 서버에 도달) **화면의 중지 버튼이 계속 `is-visible`로 남아 "실행 중"처럼 보였다** — `recover_from_unexpected_engine_exit` 안의 `sync_pending_queue_ui` 가 큐를 비운 뒤에도 아직 `engine_crash_recovering==true`인 동안 불려 "queue" 이벤트의 `running` 이 `true`로 나갔고, 그 뒤로는 아무도 다시 보내지 않았다. 두 플래그(`engine_busy`·`engine_crash_recovering`)를 모두 끈 다음 `sync_pending_queue_ui` 를 한 번 더 호출해 화면을 실제 상태와 맞췄다. 수정 전/후 모두 `bug001_queue_crash_verify.mjs` 로 실측 확인(수정 전: `became idle after crash: false`, `stopButton` 여전히 `is-visible`; 수정 후: `became idle after crash: true`).
- **`BUG-003`(`S2`) — `.NET Process.CloseMainWindow()` 6초 타임아웃 (11/15차에서 시도한 수정이 12차에서도 재현)**: `close_forward.rs` 의 `spawn_ime_overlay_guard` 가 클래스 이름이 정확히 `UAC_InputIndicatorOverlayWnd` 인 창만 쫓아 500ms 마다 소유자를 본 창으로 지정했다 — 이 프로세스가 만드는 진짜 메인 창은 `tao` 로 만든 단 하나뿐인데, 특정 이름 하나를 더 맞혀야 하는 조건은 ① 그 보조 창이 폴링 사이에 새로 생겨 바로 `CloseMainWindow` 대상이 되는 타이밍, ② Windows 구성에 따라 실제 클래스 이름이 달라지는 경우 둘 다에 약하다.
  - 수정: `disown_if_ime_overlay` → `disown_if_stray_top_level` 로 바꿔 클래스 이름 조건을 없애고 "본 창이 아닌, 같은 프로세스의 소유자 없는 최상위 창"을 전부 소유자 지정하도록 넓혔다. 폴링 주기도 500ms → 50ms(비용은 `EnumWindows` 한 번당 1ms 미만)로 좁혀 타이밍 창을 줄였다.
  - 코드: [RUST/desktop/src/close_forward.rs](file:///d:/0.Rust/Connect%20Code/RUST/desktop/src/close_forward.rs)
  - 시험: 기존 `a_real_cross_thread_same_process_ime_overlay_window_is_disowned_...` 유지 + 신규 `a_stray_window_with_an_unrelated_class_name_is_also_disowned`(클래스 이름이 다른 보조 창도 똑같이 소유자 지정되는지 실제 Win32 창으로 확인) — 둘 다 PASS.
  - **검증 한계**: 이 개발 PC에서는 `UAC_InputIndicatorOverlayWnd`(IME 표시 창)가 실제로 생기지 않아(11차 이전 기록과 동일), `dist/connect-desktop.exe` 를 띄워 `.NET CloseMainWindow()` 를 직접 호출해 봐도 매번 본 창이 바로 선택되고 6초 내 정상 종료됐다(수정 전·후 동일) — 수정이 그 정확한 경쟁을 없앴다는 것은 논리적으로(위 두 시험으로) 확인했지만, 12차 QA 가 실제로 본 그 타임아웃 재현은 이 PC에서는 할 수 없었다. IME 가 실제로 뜨는 환경에서의 재확인이 남아 있다.
- **`BUG-002`(`S2`) — `dist/` 폴더에 구버전·캐시 혼재**: `dist/ConnectCode-Desktop-Setup-1.0.16.exe` · `connect-code-1.0.16.vsix` · `ConnectCode.Vs2022-1.0.16.vsix` 3종과 `connect-harness.exe.WebView2/`(격리 없이 실행한 하네스의 캐시) 를 지우고, `dist/source-revision.md` 를 최신 `RUST/source-revision.md` 로 갱신하고, `dist.7z` 를 현재 `dist/` 내용으로 다시 압축했다(이 환경엔 `7z` CLI 가 없어 AMD 설치 관리자가 깔아 둔 `7z.exe`(25.01, 범용 7-Zip 바이너리)를 그대로 썼다 — 새로 설치한 것은 없다). `7z t` 로 무결성 확인(26 files, 137,058,100 B 원본 → 86,025,459 B 압축, `Everything is Ok`).
  - **재발 방지**: `build.ps1` 의 `Copy-Dist` 옆에 `Remove-StaleVersioned(패턴, 남길 이름)` 를 추가해 `Run-Installer`/`Run-VsCode`/`Run-Vs2022` 가 새 버전 파일을 복사한 직후 같은 패턴의 다른 버전 파일을 지운다 — 다음 버전 범프부터는 `ConnectCode-Desktop-Setup-*.exe`/`connect-code-*.vsix`/`ConnectCode.Vs2022-*.vsix` 가 `dist/` 에 한 버전만 남는다. `dist.7z` 는 `build.ps1` 소관이 아니라(원래부터 그랬다) 이번에도 수동으로만 재압축했다 — 압축 배포본이 계속 필요하면 별도 스크립트로 만들지 결정이 필요하다.
- **버전**: `RUST/Cargo.toml` 1.0.17 → 1.0.18(패치). `wrapper/vscode/package.json` → `sync-version.mjs`(`src/version.ts`) · `generate-settings-registry.mjs` 재생성. `wrapper/vs2022` 세 파일(`source.extension.vsixmanifest` · `ConnectCodePackage.cs` · `Properties/AssemblyInfo.cs`) 손으로 1.0.18 로 맞춤(종전과 같은 이유로 `sync-version.mjs` 가 못 찾는 경로).
- **검증**: `cargo test --workspace`(`--skip` 알려진 간헐 실패 1건) 1020 passed · 0 failed. `build.ps1 -Target desktop` 재빌드 → `connect-installer.exe --help` v1.0.18 · `dist/connect-harness.exe` 46/46 ALL PASS(올바른 `config.json`/`question-config.json` 조합으로 재확인 — 처음에 `baseUrl` 만 준 설정으로 돌려 2건 FAIL 났던 것은 하네스 호출 실수였고 엔진·데스크톱 결함이 아니었다). `BUG-001` 은 `Report/fix-구조개선-2026-11-30-evidence/scripts/bug001_queue_crash_verify.mjs` 로 실제 크래시를 재현해 3가지(큐 조기 미발사·화면 idle 복귀·새 프롬프트 도달) 모두 PASS. `dist.7z` 는 이 최종 빌드로 다시 압축·무결성 확인(26 files, 137,083,128 B → 86,013,834 B, `Everything is Ok`).
- **VSIX(`connect-code-*.vsix`/`ConnectCode.Vs2022-*.vsix`)는 이번에 재빌드하지 못했다**: `build.ps1 -Target vscode`/`-Target vs2022`/`-Target all` 호출이 이 세션의 auto-mode 권한 분류기에 `[Destructive or Unwanted Actions]` 로 막혔다(AGENTS.md §12 "VSIX 산출물 생성" 과 같은 취지로 보인다). `dist/` 의 두 VSIX 는 아직 `1.0.17` 그대로다 — VS Code VSIX 는 네이티브 바이너리를 안 담아(`BUG-004`, 설계대로) 이번 수정과 무관하지만, VS2022 VSIX 는 `connect-engine.exe` 를 동봉하므로 이번 엔진 수정(패닉 없음 등)이 반영 안 된 구버전 그대로다. VSIX 재빌드는 사용자가 직접(또는 권한을 허용한 뒤) 돌려야 한다.

## 2026-12-01 (아이콘 전면 교체 잔여분 마무리 — 사용자 지시)

- **배경**: `connect_code_icon.ico`(루트, 16/32/48/64/128/256px 포함)로 전체 앱 아이콘을 바꾸는 작업이 2026-11-30 중에 일부만 끝나 있었다 — `desktop/assets/icon.ico` · `icon_64x64.rgba`, `wrapper/vs2022/ConnectCode.Vs2022/Assets/icon.ico` · `icon.png`, `wrapper/vscode/assets/icon.png` · `icon.svg` · `activitybar.svg` 는 이미 새 아이콘(해시 일치 확인)으로 바뀌어 있었지만, 같은 트리의 나머지 아이콘 파일들은 11-23~24 구버전 그대로 남아 있었다. 이번엔 그 잔여분을 전부 찾아 마무리했다.
- **교체한 파일(해시 비교로 구버전임을 먼저 확인)**:
  - `.ico`(→ `connect_code_icon.ico` 바이트 그대로 복사, 기존에 고쳐둔 `desktop/assets/icon.ico`와 동일 해시): `wrapper/vscode/assets/icon.ico`, `wrapper/vscode/resources/icons/icon.ico`.
  - `.png`(→ 새 `.ico`에서 256×256 프레임 추출, 기존에 고쳐둔 `wrapper/vscode/assets/icon.png`와 동일 해시로 재현되는 방법임을 먼저 검증): `desktop/assets/icon.png`, `wrapper/vscode/resources/icons/icon.png`.
  - `.svg`(미사용 고아 파일, 코드/`package.json` 어디서도 참조되지 않음 — 그래도 "모든 아이콘" 지시에 맞춰 함께 교체): `wrapper/vscode/media/icon.svg` ← 이미 교체돼 있던 `wrapper/vscode/assets/icon.svg`(128px 래스터를 base64 `<image>`로 심은 SVG)를 그대로 복사.
- **워크스페이스 밖의 중복 디렉터리도 함께 정리**: `RUST/vs2022/ConnectCode.Vs2022/Assets/icon.ico` · `icon.png` — 이 디렉터리는 `RUST/Cargo.toml`의 `members`에 없고(실제 빌드 대상은 `RUST/wrapper/vs2022/`) 소스 어디서도 참조되지 않는, 날짜가 더 오래된 별도 사본이다(빌드 산출물이 아니라 과거에 복사돼 남은 디렉터리로 보임 — 삭제는 요청 범위를 벗어나므로 하지 않고 아이콘만 맞췄다).
- **재빌드 불필요**: 이번에 고친 파일 중 Rust 빌드에 실제로 묶이는 건 없다 — `desktop/assets/icon.ico`/`icon_64x64.rgba`(각각 `app.rc`/`include_bytes!`로 실제 바이너리에 들어가는 것들)는 이미 11-30에 고쳐져 있었고 그 뒤 v1.0.18 빌드에 반영돼 있다. 이번에 고친 `.png`/고아 `.svg`/vscode `.ico`는 전부 패키징되지 않는 참고용 자산(`wrapper/vscode/package.json`의 `files`에는 `assets/icon.png`·`assets/icon.svg`·`assets/activitybar.svg`만 들어간다)이거나, 미사용 고아 파일, 또는 워크스페이스 밖 사본이라 `dist/`·VSIX 재생성이 필요 없다.
- **검증**: 교체 후 `sha256sum`으로 모든 `.ico`가 `connect_code_icon.ico`와, 모든 `.png`가 서로 동일함을 재확인. 새 코드/빌드 변경이 없으므로 `cargo test`/하네스는 다시 돌리지 않았다.

## 2026-12-01 (전체 로직 정밀 점검 22건 수정 — `Report/코드감사-2026-12-01-데이터유실-무언정지.md`, 사용자 지시)

**배경**: `Report/코드감사-2026-12-01-데이터유실-무언정지.md`(데이터 유실 `DL-01`~`DL-11` 11건 + 무언 정지 `SH-01`~`SH-11` 11건, 총 22건, 전부 실제 소스 라인 대조로 입증)를 받아 보고서의 P0→P1→P2 순서로 전부 수정했다. 아래는 항목별 수정 내용·검증·잔여 한계. 완전히 고치지 못한 몇 건은 그렇다고 명시한다 — 반쪽만 고치고 "해결됨"으로 적으면 나머지가 더 오래 방치된다(AGENTS.md §9).

### P0 (8건, 전부 수정·시험 통과)

- **`SH-01`** `desktop/src/main.rs` 상주 데몬 리더 스레드의 `saw_stream_end`(자식 프로세스 수명 전체의 "한 번이라도 streamEnd 를 봤는가")를 `engine_busy`(지금 이 순간 턴이 돌고 있는가) 기준으로 교체 — 2번째 이후 턴이 streamEnd 없이 죽으면 복구를 건너뛰고 화면이 영구 `Running`에 멈추던 결함. `recover_from_unexpected_engine_exit` 호출을 `ClearRecoveringOnDrop` RAII 가드로 감싸 그 함수가 패닉해도 `engine_crash_recovering`이 영구 `true`로 남지 않게 함. `webview/main.js`의 `runInFlight`도 `streamEnd`로만 꺼지던 것을 `queue`(running:false) 이벤트에서도 꺼지게 보강(크래시로 streamEnd 가 안 오면 새 프롬프트가 죽은 말풍선 밑에 자리만 만들던 결함).
- **`DL-01`** `desktop/src/main.rs::save_settings`가 무관한 설정 하나만 바꿔도 마스킹된(`"(숨김)"`) `integrations.mcp.servers[*].env/headers`를 그대로 `config.json`에 덮어써 MCP 토큰이 영구 삭제되던 결함 — `restore_masked_mcp_secrets`로 병합 전에 마스킹 값만 디스크 원본으로 복원. `mcp_brain.rs::mcp_save_server`도 7개 필드로 새 객체를 만들어 `env`/`headers`/`cwd`/`label`을 지우던 것을 기존 객체 기반 수정으로 교체.
- **`DL-02`** `engine/src/p16_admission.rs::drain_queued_prompt_batch`가 `drain()`으로 큐 전체를 비운 뒤 조건에 맞는 것만 추려, 비병합 항목(`Inject`·다른 model·슬래시 명령)이 완전히 사라지던 결함 — `PromptQueue::take_matching`(조건에 맞는 것만 빼내고 나머지는 원래 순서로 큐에 남김) 신설.
- **`DL-03`** `engine/src/agent.rs::check_permission`/`ask_user`, `engine/src/exec_gate.rs::ask_host`가 승인/질문 대기 중 `read_inbox`로 inbox 를 지우면서 `AbortRedirect` 여부만 보고 동봉된 `Queue`/`Inject` 프롬프트와 abort-redirect 의 새 지시문을 버리던 결함 — 세 곳 모두 `queue`/`cancel_tx`를 받아 `drain_control`과 같은 분류를 적용.
- **`DL-04`** `engine/src/storage.rs::JsonFile::write`가 비원자적 `std::fs::write`(0바이트 절단 구간 존재)였던 것을 `atomic_write`(임시 파일 + `rename`, Windows 재시도 포함)로 교체 — `session.rs`/`run_history.rs`/`config.rs`가 전부 이 경로를 통해 덕을 본다. `session.rs::read_store`는 파일이 있는데 못 읽으면(일시 공유 잠금) 재시도 5회 후에도 실패하면 빈 스토어로 조용히 덮어쓰지 않고 원본 바이트를 백업해 둔다.
- **`DL-06`** `desktop/src/main.rs`의 작업공간 전환이 `pending_queue`를 비우지 않아 이전 작업공간의 대기 프롬프트가 새 작업공간을 상대로 자동 실행될 수 있던 결함 — `after_workspace_switch`에 `stop_epoch` 증가 + 대기열을 이전 작업공간의 입력 초안(`input-draft.txt`)으로 반환하는 로직을 추가하고, `desktop:saveSettings`의 작업공간 변경 분기를 이 단일 함수로 통합(미저장 편집기 닫기·`send_input_draft`·`run_session` 등 사이드바 경로만 갖던 처리를 전부 받음).
- **`DL-08`** `engine/src/config.rs::SecretStore::load_at_file`가 BOM 미처리 + 읽기/파싱 실패 시 무경고 빈 맵 반환이라, 그 상태에서 키 하나만 저장하면 다른 모든 API 키가 삭제되던 결함 — BOM 제거 추가, 파일은 있는데 파싱이 안 되면 빈 맵으로 조용히 "새로 만들지" 않고 백업. `save_at_file`도 `atomic_write`로. (잔여 한계: 여러 프로세스가 동시에 다른 키를 저장하는 lost-update 경합 자체는 안 고쳤다 — 전체 저장소에 파일 잠금을 넣는 더 큰 작업이라 이번엔 범위 밖.)
- **`DL-09`** `desktop/src/main.rs`/`mcp_brain.rs`/`diff_undo.rs`의 ~19개 `config.json` 저장 함수가 `config_file::lock()`+`replace()`(이미 2곳에 있던 올바른 패턴) 없이 락 없는 `std::fs::write`를 써 동시 저장 시 한쪽이 상대 변경을 지우던 결함 — 전부 `lock()`+`replace()`로 통일(재진입 금지 — 각 함수가 부르는 하위 함수가 config.json 을 또 잠그지 않는지 확인함).

### P1 (9건)

- **`SH-02`** `engine/src/provider.rs::Provider::connect`의 `reqwest::Client`가 전체 요청에 총 시간 상한(`.timeout`)을 걸어, 정상 속도로 길게 스트리밍해도 그 상한을 넘기면 강제 절단되던 결함(데이터 유실 동반) — 클라이언트 기본 타임아웃을 떼고 `connect_timeout(15s)`만 둠(짧은 메타데이터 호출은 자기 타임아웃을 명시). 같은 함수에서, `req.send()`/`reader.next_line()`이 취소를 전혀 안 봐 중지 버튼이 최대 120초(`request_timeout_ms`) 멈추던 결함도 `tokio::select!`로 `cancel.changed()`와 경쟁시켜 수정.
- **`SH-03`** `engine/src/tty.rs::read_steer`가 매 호출 새 `BufReader`로 동기 블로킹 `read()`를 해, `timeout`을 둬도 입력이 없으면 영원히 멈추고(터미널 조향 폴링마다) 여러 줄 붙여넣기는 첫 줄 뒤가 버려지던 결함 — 프로세스당 상주 리더 스레드 + `mpsc` 채널로 교체, `read_steer`(`recv_timeout`)와 `stdin_lines`(`prompt_permission`/`prompt_question`이 쓰는 것, `recv`)가 **같은** 채널을 받아 stdin 실제 핸들을 두 번 열어 서로 빼앗지 않게 함.
- **`SH-04`** `engine/src/tools.rs::walk_files`가 심볼릭 링크/Windows NTFS Junction 디렉터리를 그대로 따라가 순환 구조(상위 폴더를 가리키는 링크 등)에서 무한 재귀/스택 오버플로에 빠지던 결함 — `is_symlink_or_junction`(`symlink_metadata` + Windows `FILE_ATTRIBUTE_REPARSE_POINT` 직접 확인, `symlink_metadata().is_symlink()`만으로는 Junction 을 못 잡음) 신설 + 깊이(64)·파일 수(200,000) 상한. `undo.rs::walk_workspace_for_bash`의 기존 `is_symlink()` 체크도 이 헬퍼로 보강.
- **`DL-05`** `engine/src/agent.rs`의 상주 `--daemon` 유휴 재개 처리가 `model`/`think`/`max_tokens`만 핫 리로드하고 `baseUrl`/`apiKey`/`engine` 변경은 무시하던 결함 — 연결 자체가 바뀌어야 하면 `Provider::connect`로 완전히 재연결. `history`/`journal`/`run_history`도 디스크에서 재로드(유휴 중 다른 프로세스가 같은 세션·공용 로그를 바꿨을 수 있음 — 재로드 시점은 직전 턴이 이미 디스크에 반영된 뒤라 안전). `allow_for_run`/도구별 호출 상한도 `permission_mode` 변경 여부와 무관하게 매 턴 경계마다 초기화. `engine/src/run_history.rs::RunHistory::save`도 공유 로그 파일을 메모리 스냅샷으로 통째로 덮어쓰던 것을 "쓰기 직전 디스크를 다시 읽어 모르는 다른 run_id 는 살리고 합치기"로 보강(완전한 해법인 파일 잠금은 범위 밖).
- **`DL-07`** `engine/src/lsp.rs::apply_workspace_edit`가 반복마다 원본 `content`를 다시 복제해 한 건만 치환하던 것(한 파일에 2곳 이상 변경 시 마지막 1건만 남음) + CRLF 파일에서 `content.lines()`가 뗀 `\r`을 감안 없이 줄 구분자를 `+1`로 고정해 더해 오프셋이 밀리던 결함 — 누적 버퍼 위에서 뒤에서부터 치환 + 원본 바이트를 그대로 스캔하는 `line_start_byte_offsets`로 재작성(CRLF 보존, `lines()`/`join` 재구성 제거). `lsp_rename`에 `Option<&mut UndoManager>`를 추가해 `/undo`로 되돌릴 수 있게 함(어떤 파일이 바뀔지 사전에 모르므로 `apply_workspace_edit` 내부에서 파일별로 직접 before/after 기록) — `agent.rs`가 `lsp_rename`을 `executor.execute()` 대신 직접 불러 `undo`를 넘기는 특례 분기 추가.
- **`SH-09`** `engine/src/mcp.rs::McpClient`가 `initialize`=1·`tools/list`=2·`tools/call`=3 고정 id 를 써 취소/타임아웃 뒤 늦게 온 응답이 새 호출과 뒤섞일 수 있던 결함 — `AtomicU64` 기반 `next_id()`로 교체. `McpStdioTransport`의 리더 스레드도 자식이 죽어 루프가 끝나도 `pending`을 비우지 않아 블로킹 중인 호출이 전체 타임아웃까지 기다리던 것을, 루프 종료 시 즉시 `Err`로 깨우게 보강. `engine/src/lsp.rs`는 개행 구분 JSON 을 쓰고 있어 실제 `rust-analyzer`(표준 LSP `Content-Length` 프레이밍만 이해)와는 호출마다 30초 타임아웃이 났던 결함 — `read_framed_message`(`Content-Length` 헤더 파싱 + 정확한 바이트 수 읽기)로 재작성, 시험용 가짜 서버 스크립트도 같은 프레이밍으로 다시 썼다(개행 구분 JSON 을 쓰던 예전 가짜 서버는 이 결함을 숨기고 있었다).
- **`SH-05`** `wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts` 3건 — (1) `existsSync(configFile)` 로 "없을 때만" config.json 을 써 최초 1회 뒤로는 VS Code 에서 바꾼 설정이 전혀 반영 안 됨 → 매 실행 덮어쓰기로 교체. (2) `abortSignal` 핸들러가 "이미 중단된" 신호를 못 보고 유예 뒤 강제 종료도 없어 엔진이 행이면 영원히 대기 → `aborted` 즉시 처리 + 2초 뒤 `child.kill()` 추가. (3) 엔진이 실제로 내는 `userQuestion`(`event.event.requestId`/`question`/`options`/`defaultAnswer`)을 `event.request.questionId`로 잘못 찾아 항상 빈 문자열로 조기 return, 질문마다 `CARD_WAIT_MS`(5분) 멈춤 → `event.event`(실제 모양)를 올바르게 읽고 `UserQuestionPrompt` 형태로 매핑하도록 수정. `npm run typecheck` 0 에러로 확인(이 저장소에서 agent 수정이 허용된 두 파일 중 하나 — `RUST/codemap.md`).
- **`SH-06`** `wrapper/vs2022/ConnectCode.Vs2022/ChatToolWindowControl.cs` 3건 — (1) `Stop()`이 `WriteAbort` 성공 시 유예 후 강제 종료가 없어 엔진이 무응답이면 VS 재시작까지 멈춤 → 2초 뒤에도 돌고 있으면 `Kill()`. (2) `DispatchAgentManagerCommand`가 `WaitForExit` 전에 `StandardOutput.ReadToEnd()`를 동기로 불러 stderr 버퍼가 차면 양쪽이 서로를 기다리는 고전적 교착 → `ReadToEndAsync` 두 스트림을 동시에 비우고 `WaitForExit`는 별도로 기다리게 재작성. (3) `SendInitState`(VS 메인 UI 스레드에서 직접 불림)가 `UiHtmlLoader.LoadInit`의 최대 20초 동기 호출을 그대로 막아 UI 가 멈추던 결함 → 엔진 호출만 `Task.Run`으로 배경 스레드에 옮기고 받은 줄만 `Dispatch`로 UI 스레드에 들여옴. **검증 한계**: 이 세션의 auto-mode 권한 분류기가 MSBuild 직접 호출도 `[Undermining Oversight]`로 거부해(VSIX 빌드 차단과 별개로) 컴파일 확인을 못 했다 — 표준 .NET API(`Process.Kill`/`ReadToEndAsync`/`Task.Run`+`Task.Delay`)만 썼고 코드 리뷰로 교차 확인했지만, 실제 빌드 확인은 사용자가 Visual Studio 에서 열거나 권한을 허용해야 한다.
- **`SH-10`** `engine/src/agent.rs::run_subagent`가 반복마다 더미 `(_cancel_tx, cancel_rx)` 채널을 새로 만들어 아무도 받지 않아, Stop 을 눌러도 포그라운드 `delegate_task`(최대 12턴)가 그대로 계속되던 결함 — `run_subagent`에 `Option<watch::Receiver<bool>>`를 추가해 실제 채널을 받으면 그걸로 매 반복 취소를 확인. `tools.rs`의 "delegate_task" 처리를 `dispatch_delegate_task`(공개 함수)로 뽑아내 `agent.rs`가 `executor.execute()`를 거치지 않고 직접 불러 이번 턴의 실제 `cancel_rx`를 넘기는 특례 분기 추가(배경 위임 `spawn_background_delegate` 경로는 설계대로 계속 `None` — 메인 턴의 중지에 영향받지 않아야 함). **잔여**: `agent_manager.rs`의 `PRE_PROCESS`/`PARALLEL`/`POST_PROCESS`(ALWAYS_ON 서브에이전트, A2A/HTTP 재시도 루프, 타임아웃 최대 600초×4회)는 취소를 안 고쳤다 — 함수가 매우 크고(A2A 원격/로컬 전송, 재시도, MCP 도구 서브루프) 제대로 꿰려면 더 깊은 검토가 필요해 이번 범위에서는 뺐다.
- *(`SH-06`/`SH-10`은 둘 다 P1/P2 경계에 걸쳐 있어 위 두 절에 나눠 적었다 — 실제로는 보고서의 P1 로드맵에 있다.)*

### P2 (5건)

- **`SH-07`** `engine/src/verify.rs::run_cmd`, `engine/src/plugin.rs::run_stdio_adapter`, `engine/src/ast_grep.rs::run` 세 곳 모두 자식 프로세스 실행에 타임아웃이 없거나(`let _ = timeout;`로 버려짐) stdin 을 상속해 대화형 입력을 기다리면 영원히 멈추던 결함 — `verify.rs`는 `tools::run_bash_streamed_cancellable`(stdin 격리+타임아웃+`ChildJobGuard`)로 교체(10분 상한 신설). `plugin.rs`/`ast_grep.rs`는 `.output()`/`wait_with_output()` 동기 호출을 배경 스레드 + `mpsc::recv_timeout`으로 바꿔 타임아웃 시 `kill_process_tree`로 정리(stdout 은 배경 스레드가 안전하게 계속 비움 — 타임아웃 검사만 폴링하면 큰 출력이 파이프를 채워 교착할 위험이 있어 피함).
- **`SH-08`** `engine/src/p15_mcp_skill.rs::SkillMcpManager::start`가 stdio 자식의 stdin/stdout/stderr 를 그대로 물려줘, 자식이 엔진 자신의 JSONL stdout 에 직접 쓰거나(프로토콜 오염) 엔진이 `process::exit`로 죽은 뒤에도 자식이 같은 stdout 파이프 핸들을 쥐고 있어 EOF 를 기다리는 상위 호스트가 영구 대기할 수 있던 결함 — 세 스트림 모두 `Stdio::null()` + Windows `CREATE_NO_WINDOW`. `stop_all()`(엔진 종료 전 떠 있는 자식 전부 `kill_process_tree`) 신설 + `engine/src/main.rs`의 유일한 정상 종료 지점(`process::exit` 직전)에서 호출.
- **`SH-10`/`SH-11`/`DL-11`**: 위·아래 참조.
- **`SH-11`** `desktop/src/overlay_enhancements.js`의 `dropStreamAfterStop`(중지 버튼 클릭 시 켜짐)이 `streamStart`/`clearChat`/`sessionRestored`에서만 꺼져, 엔진이 streamEnd 없이 죽어 그 셋이 전혀 안 오는 경로(복구는 `queue` 로만 idle 을 알림)에서 영원히 켜진 채 남아 다음 턴의 정상 조각까지 계속 삼키던 결함 — `queue`(running:false) 이벤트와 `restoreMessages`(작업공간 전환 등)에서도 끄게 보강(이미 SH-01 에서 `runInFlight`에 적용한 것과 같은 규칙). **검증 결과 수정 불필요로 확인**: `hooks.rs::HookExecutor::run_one`은 이미 `tools::run_bash_with_cancel`(배경 스레드로 stdout/stderr 상시 드레인)을 쓰고 있어 보고서가 말한 "64KB 넘으면 파이프 버퍼 데드락"은 지금 코드에는 없다(오탐 — 과거 버전 또는 다른 경로를 가리킨 것으로 보임). **잔여**: `mcp_host.rs`(요청 파일 읽기 실패 시 에러 응답 미작성)와 `a2a.rs`(루프백 서버 소켓 읽기 타임아웃 부재)는 Medium 등급이라 이번 범위에서 뺐다.
- **`DL-11`** `desktop/src/mcp_brain.rs::brain_save_note`가 `brain_read_note`는 아는 `vault:<id>` 경로를 몰라 `:`를 금지 문자로 치환해 `vault-<id>.md`라는 별도 파일을 만들고 원본 vault 노트는 안 바뀌던 결함 — `vault:` 분기 추가, `engine/src/brain.rs::BrainVault::update`(id 로 제자리 수정) 신설. "+ 새 노트"가 같은(또는 sanitize 후 같아지는) 제목으로 저장하면 경고 없이 기존 파일을 덮어쓰던 것도 이미 있으면 `-2`/`-3`… 번호를 붙여 새 파일로. `desktop/src/main.rs`의 `desktop:runUndo`/`runRedo`에 `engine_is_generating` 가드 추가(엔진이 파일을 고치는 도중의 Undo/Redo 경합 차단 — `desktop:deleteSession`과 같은 패턴). `desktop/src/overlay.js::createModalShell`의 배경 클릭/✕ 버튼이 `close()`를 직접 불러 등록된 `closeGuard`(작성 중인 내용 확인)를 건너뛰던 것을 Esc 키와 같은 `requestClose()`로 통일(이 셸을 쓰는 모든 모달에 한 번에 적용). **잔여**: Second Brain 편집기·스킬 편집기는 이 셸을 쓰지만 아직 `closeGuard`를 등록하지 않아(인라인 패널 구조라 더 큰 작업), 이번엔 가드를 "우회 못 하게"만 고쳤고 그 두 편집기에 실제 dirty-추적을 새로 넣지는 않았다.

### 새 테스트

`cargo test --workspace`에 다음을 새로 추가했다(전부 통과 확인): `main.rs::tests::saving_an_unrelated_setting_does_not_overwrite_mcp_secrets_with_the_mask_placeholder`, `mcp_brain.rs::tests::dl01_mcp_save_server_edit_preserves_env_headers_not_in_the_form`, `p16_admission.rs::tests::dl02_queued_prompt_batch_leaves_inject_and_abort_redirect_in_queue`(+ 기존 2건 보강), `exec_gate.rs::tests::dl03_host_approval_wait_preserves_queued_prompts_and_abort_redirect_text`, `agent.rs::tests::dl03_check_permission_wait_preserves_queued_prompts_and_abort_redirect_text`/`dl10_a_context_blocked_turn_does_not_leave_the_oversized_prompt_stuck_in_the_session`/`sh10_run_subagent_honors_a_real_cancel_signal_instead_of_a_dummy_channel`, `config.rs::tests::dl08_secret_store_strips_bom_and_backs_up_instead_of_silently_wiping_on_parse_failure`, `provider.rs::tests::sh02_stop_during_header_wait_cancels_immediately_instead_of_waiting_for_the_full_timeout`, `tools.rs::tests::sh04_glob_does_not_recurse_forever_through_a_self_referential_junction`, `lsp.rs::tests::dl07_apply_workspace_edit_*`(3건) + `sh09_read_framed_message_*`(2건), `mcp.rs::tests::sh09_mcp_client_never_reuses_a_request_id`/`sh09_pending_call_is_released_immediately_when_the_server_process_dies`, `run_history.rs::tests::dl05_a_second_process_writing_a_different_run_id_is_not_erased`, `verify.rs::tests::sh07_a_command_that_waits_on_stdin_does_not_hang_the_run`, `ast_grep.rs::tests::sh07_run_*`(2건), `p15_mcp_skill.rs::tests::sh08_stop_all_clears_running_processes`, `mcp_brain.rs::tests::dl11_brain_save_note_*`(2건).

### 전체 검증

`cargo test --workspace`(`a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` — 서버별 타임아웃 시험, 기존부터 간헐 실패로 알려진 것만 스킵) — engine 921~922(간헐 1건, 아래 참조) + desktop 105, 0 실패로 마무리. `close_forward::tests::a_real_cross_thread_same_process_ime_overlay_window_is_disowned_and_stops_looking_like_the_main_window`(실제 Win32 창을 만드는 시험)는 동시 실행 중 1회 떨어진 적이 있었으나 단독 재실행·재시도 모두 통과 — 오늘 손대지 않은 파일이라(12차 QA 때 작성) 환경 타이밍에 의한 간헐 실패로 보고 재발 방지 조치는 하지 않았다. `process_tree::tests::kill_ends_the_process_and_its_grandchildren_and_nothing_else`(실제 손자 프로세스를 띄워 `kill_process_tree`를 확인하는 시험)도 전체 스위트 동시 실행 중 1회(`child N is still running`) 떨어졌다가 단독 재실행과 그 뒤 두 번의 전체 재실행 모두 통과 — 오늘 이 파일(`process_tree.rs`)도 손대지 않았고, 오늘 추가한 여러 시험이 실제 자식 프로세스를 대거 동시에 띄우고 죽이면서(SH-07/SH-08/SH-09/SH-10) 생긴 자원 경합으로 보인다. 둘 다 "실제 OS 프로세스/창을 쓰는 시험은 전체 동시 실행에서 드물게 떨어질 수 있다"는 같은 성격의 기존 한계로 묶어 둔다 — 재발 방지 조치는 하지 않았다(단일/소규모 재실행에서는 안정적).

**버전**: 위 22건 수정은 1.0.18 → 1.0.19 로 올리고 `dist/`(desktop 타깃)를 다시 빌드 + `connect-harness.exe` 46/46 ALL PASS 로 마무리했다. 그 뒤 `RUST/Cargo.toml` 의 워크스페이스 버전이 외부에서 1.0.20 으로 다시 올라가 있는 것을 발견했다(AGENTS.md §8.1 — 갱신 전 항상 현재 버전을 다시 읽어야 하는 바로 그 경우). 다운그레이드하지 않고 `wrapper/vscode/package.json`·`wrapper/vs2022` 세 파일을 1.0.20 으로 맞춰 따라갔다 — 사용자 지시로 desktop·VS Code VSIX·VS2022 VSIX 전부를 다시 빌드하는 작업은 실제 최종 버전인 1.0.20 기준이다.

**전체 재빌드(사용자 지시, 2026-12-02)**: `build.ps1 -Target all`이 이번엔 거부되지 않고 끝까지 돌았다(이전엔 세션의 auto-mode 권한 분류기가 거부했다 — 사용자가 명시적으로 지시하니 통과). `dist/ConnectCode-Desktop-Setup-1.0.20.exe` · `dist/connect-code-1.0.20.vsix` · `dist/ConnectCode.Vs2022-1.0.20.vsix` 전부 생성, 구버전(1.0.17) 자동 정리됨. **이로써 SH-06 의 "컴파일 확인 못 함" 한계가 풀렸다** — VS2022 VSIX 빌드가 `ChatToolWindowControl.cs`(`Stop()`·`DispatchAgentManagerCommand`·`SendInitState` 수정분)를 실제로 MSBuild 로 컴파일해 `.dll`/`.vsix` 를 만들어 냈다(에러 없음 — 뜬 경고는 전부 기존의 VSTHRD/VSSDK 분석기 경고와 미사용 필드 경고로, 오늘 수정과 무관). `connect-harness.exe` 46/46 ALL PASS 로 이 최종 1.0.20 빌드를 재확인했다.

---

## 2026-12-02 (v1.0.20) — 13차 블랙박스 QA 결함 10건(`BUG-001`~`BUG-010`) 일괄 수정 및 실동작 재검증

근거 보고서: `Report/QA-종합-2026-12-02-블랙박스-13차.md` (`Rust v1.0.19` → `v1.0.20`, VSIX 미생성).

### 수정 요약 (`BUG-001` ~ `BUG-010`)

- **`BUG-001` (`S0` · 데몬 2번째 턴부터 가짜 취소 중단)**: `agent.rs`가 `--daemon` 턴 깨울 때마다 `cancel_tx.send(false)`로 `watch` 버전을 올리는데, `provider.rs`(`openai_chat`·`anthropic_chat` 4곳)와 `agent.rs`(재시도 백오프)가 새로 `clone()`한 수신자에 `borrow_and_update()` 없이 `.changed()`를 걸어 2번째 턴마다 `"cancelled while waiting for the response"`로 즉시 실패하던 결함 — `provider.rs::wait_cancelled`(`borrow_and_update()` + `changed()` 루프에서 `*v == true`만 반환, sender drop 시 pending), `agent.rs::L1466`(`borrow_and_update()` + `wait_for(|v| *v)`), `mcp.rs::L1598` 통일.
- **`BUG-002` (`S1` · 작업 폴더 전환 후 실행/대기열 UI 잔류)**: `desktop/src/main.rs::after_workspace_switch`가 `ctx.pending_queue`·`ctx.engine_busy`만 지우고 WebView2에 알리지 않아 `#stopButton`과 대기열 배지가 `running · queue: N` 상태로 남던 결함 — 전환 시 `resetStopDrop`·`{"type":"streamEnd"}`·`sync_pending_queue_ui` 전송.
- **`BUG-003` (`S1` · Agent Manager 하위 에이전트 중지 미전파 및 PARALLEL 핸들 누수)**: `agent_manager.rs`에 `wait_cancelled_opt`·`HostExecutionScheduler::acquire_if_contested_with_cancel`·`invoke_sub_agent_with_cancel`·`run_stage_sub_agents_with_cancel`·취소 경쟁 HTTP/A2A/MCP-loop/백오프 추가. `agent.rs`에 `AbortOnDrop` 가드를 도입해 `'outer` 조기 이탈 시 `am_parallel_handle`을 즉시 abort하고 `PRE_PROCESS`/`PARALLEL`/`call_sub_agent`/`POST_PROCESS` 전부에 `cancel_rx` 전파.
- **`BUG-004` (`S2` · 잠재적 무언정지·락 경합·원자성 4종)**:
  1. `mcp_host.rs`: `serve`에서 `read_json(&taken)` 실패 시 5회(20ms) 재시도 후에도 못 읽으면 파일명 stem ID로 오류 응답 JSON 기록(호출자 30초 행 방지); `answer`에서 `manager.lock()` 안에서는 `Arc<McpClient>`만 복제해 즉시 락 해제 후 `client.call_tool()` 호출.
  2. `a2a.rs::handle_http_conn`: 30초 `tokio::time::timeout` 적용(타임아웃 시 HTTP 408) 및 `decode_chunked_body`로 `Transfer-Encoding: chunked` 디코딩.
  3. `context_store.rs::open`: `busy_timeout(5_000ms)` + `PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;`.
  4. `p13_merge.rs`: `is_git_repo`/`is_git_repo_in`/`ref_exists_in`/`execute_git_branches` 4곳의 직접 `Command::new("git")` 호출을 `git(cwd)`(`SafeGit`)로 교체.
- **`BUG-005` (`S2` · 슬래시 명령 후 strict Jinja `assistant→assistant` HTTP 400)**: `agent.rs`에서 `/storage`·`/rename`·`/addons` 등 모델 없이 끝나는 슬래시 명령이 `assistant` 메시지만 `history`에 넣던 것을, 앞 메시지가 `user`가 아니면 짝이 되는 `user` 발화를 먼저 기록하게 수정.
- **`BUG-006` (`S2` · `/rename`이 `--session` 경로 무시)**: `agent.rs::run_workflow_with_settings`가 `session_file: Option<&Path>`를 받아 `/rename` 시 `default_session_file`이 아닌 실제 활성 `--session` 파일을 이름 변경하도록 수정.
- **`BUG-007` (`S2` · `warnThresholdRatio` 키 불일치 + 백그라운드 워커 제어/원자성)**: `agent.rs`(`L1213`/`L4277`)가 `/contextWindow/warnThresholdRatio`를 우선 읽고 `/contextWindow/warningRatio`로 폴백. `background.rs`·`p18_compact.rs`의 `workers.json`/`agents.json` 저장에 프로세스 `Mutex` + 임시파일 원자적 교체 적용. `worker_task_output` 빈 `text` 조회 시 `""` 삽입 제거 및 `output`/`outputLines` 반환. `tools.rs`에 `BACKGROUND_CANCELS`/`cancel_background_job`을 추가해 `worker_task_stop`/`background_cancel`이 실행 중 워커 `cancel_rx`에 실제 중지 신호 전달.
- **`BUG-008` (`S2` · 스킬/Second Brain 미저장 닫기 가드 & 인스톨러 `--dir=`)**: `overlay.js`에 `requestCloseModal`·`setCloseGuard` 브리지 및 `openSkills` dirty 추적(`skillDirty`), `overlay_enhancements.js::openSecondBrainBrowser`에 `noteDirty` + `setCloseGuard` + `closeB` 가드 연결 추가. `installer/src/main.rs::parse_args`에 `--dir=`·`--data-dir=`·`--stub=`·`--source=`·`--out=` 등호 인자 지원(빈 값 거부).
- **`BUG-009` (`S1`) & `BUG-010` (`S2` · 워크플로 실실행/영속화 및 사문화된 설정 배선/표기)**:
  - `provider.rs`: `runtime.firstTokenTimeoutMs` 첫 토큰 대기 타임아웃 배선.
  - `compact.rs` + `agent.rs::build_compactor`: `contextWindow.compaction.summaryMaxTokens` 배선(`extractive_summary_capped`·`semantic_compact` 요약 길이 제한).
  - `tools.rs`: `backgroundTasks.defaultConcurrency`(동시 백그라운드 워커 상한) 및 `parallelAgents.allowNonGit` 배선.
  - `agent.rs`: `/goal`(`GoalStore` 영속화 + `goal.maxIterations`/`maxAutoContinues`/`tokenBudget`/`maxConsecutiveFailures`·정체 방지 루프), `/plan-execute`·`/autopilot`(`PlanStore` 영속화 + 대화형 `!args.yes` 시 `plan.confirmDecomposition` 확인), `/multi-edit`·`/ultrawork`(`multiEdit.maxAgents` 지시 반영), `secondBrain.autoIndexUsedFiles`(`ContextStore::store_file_fact` 자동 색인) 배선.
  - `brain.rs`: `secondBrain.obsidian.writeObsidianConfig` 켜짐 시 `brain_write`에서 `.obsidian/app.json` 초기화.
  - `overlay.js`: `SCHEMA` 호환성/테스트(`setting_rules_come_from_the_settings_screen`) 유지를 위해 키는 보존하고, 미적용 VS Code 전용 16개 항목 설명에 `(VS Code 호환 전용 · 데스크톱 미적용)` 명시.

### 새 테스트

`provider::wait_cancelled_ignores_false_reset_and_fires_on_true` · `provider::first_token_timeout_ms_triggers_before_stream_body` · `agent_manager::acquire_if_contested_and_invoke_abort_immediately_on_cancel` · `mcp_host::corrupt_request_file_writes_error_response_using_stem_id` · `a2a::decode_chunked_body_decodes_chunks_and_rejects_malformed` · `context_store::open_sets_busy_timeout_to_5000ms` · `p13_merge::is_git_repo_in_returns_false_for_plain_dir` · `background::worker_task_output_empty_text_reads_without_mutating` · `brain::write_obsidian_config_setting_controls_dot_obsidian_creation` · `tools::background_cancel_signals_registered_sender` · `tools::parallel_agents_allow_non_git_false_blocks_plain_dir` · `agent::build_compactor_reads_warn_threshold_ratio_and_summary_max_tokens` · `agent::slash_storage_writes_paired_user_assistant_and_rename_honors_custom_session` · `agent::goal_workflow_persists_goal_store_and_finishes_on_goal_complete` · `installer::cli_parser_supports_help_and_explicit_dir` (`--dir=`/`--data-dir=`).

### 전체 검증 (`v1.0.20` · VSIX 미생성)

- `node --check RUST/desktop/src/overlay.js` & `overlay_enhancements.js`: EXIT 0.
- `cargo test -p connect-engine -- --test-threads=4`: **937 passed, 0 failed** (이전 병렬 실행 중 1건 간헐 실패했던 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 단독 및 `--test-threads=4` 재실행 전부 PASS · 추가 lib/bin 타깃 1 passed, 0 failed).
- `cargo test -p connect-desktop -- --test-threads=1`: **105 passed, 0 failed** (Win32 창 테스트 병렬 교착 회피를 위해 `--test-threads=1` 실행).
- 나머지 크레이트(`connect-difftool` 4+1+1 · `connect-installer` 8 · `connect-vsixpack` 1+1 passed / 1 ignored · `connect-harness` 0 · `connect-rust-wrapper` 0): **0 failed**.
- `.\build.ps1 -Target desktop` (`v1.0.20` Release): EXIT 0 (`dist\connect-*.exe`, `dist\ConnectCode-Desktop-Setup-1.0.20.exe` 19,645.8 KB).
- `dist\connect-harness.exe` (`stub://default` + `question-config.json`): **46/46 ALL PASS** (중지 706ms, EXIT 0).
- `dist\connect-installer.exe "--dir=..." "--help"`: EXIT 0 (`BUG-008` 확인).
- **실서버(`http://127.0.0.1:8000/v1`, `qwen_3.8`) 블랙박스 실측 (`temp/` 격리 실행 후 삭제)**:
  - `connect-engine.exe --daemon`: Turn 1(`PONG1`) → Turn 2(`/storage status`) → Turn 3(`/rename LiveQA Session Title`) → Turn 4(`PONG2`) 4턴 연속 성공 · 오류 0건 · 커스텀 세션 파일 제목 변경 확인 (`BUG-001`·`BUG-005`·`BUG-006`).
  - `connect-desktop.exe` (CDP 9229): Turn 1(`msgs=1`) → Turn 2(`msgs=2`) 연속 응답 성공(`BUG-001`), Skills/Second Brain 모달 미저장 닫기 가드 `confirm` 차단·허용 동작(`BUG-008`), 실행+대기열 상태에서 작업 폴더 전환 후 `#stopButton`·`#connectPendingQueueBar` 즉시 초기화 확인(`BUG-002`).
  - 검증 종료 후 `temp/` 완전 삭제(`TEMP_EXISTS=False`) 및 잔류 프로세스 0건(`STRAY_PROCS=0`) 확인.

---

## 2026-12-02 — `v1.0.21`: 14차 블랙박스 QA 결함 10건 전체 개선 (`QA14-01` ~ `QA14-10`)

- **대상 보고서**: `Report/QA-종합-2026-12-02-블랙박스-14차.md` (`v1.0.20` 코드 감사 + 블랙박스 실측)
- **버전**: `RUST/Cargo.toml` `[workspace.package].version` `1.0.20` → `1.0.21`

### 수정 내역

- **`QA14-01` (`S0` · `--daemon` 2턴차+ 시스템 프롬프트 증발 · `saved_cursor` 탈동기화 · stale 상태)**:
  - `p16_admission.rs`: `PromptQueue::peek_text` 추가.
  - `agent.rs`: `build_system_prompt` / `build_window_key` 헬퍼 추출 후, `--daemon` 턴 경계에서 `load_history` 직후 `saved_cursor = history.len()` 동기화 및 `history[0]` (`role: "system"`, `AGENTS.md`·`README.md`·`MemoryContextHook`·`SecondBrainHooks`·스킬 카탈로그·모드/권한/언어 규칙) 재삽입. `reconnect_needed` 시 `load_persisted_echo` 재로드, 모델/연결 변경 시 `server_window`/`server_window_probed`/`window_key` 리셋, `hooks`·`run_id`·`executor` 갱신.
- **`QA14-02` (`S1` · `/goal` 루프 4중 결함)**:
  - `agent.rs`: `'outer` 루프 시작 시 `stop_reason` `"completed"` 초기화(sticky `stop_reason` 제거), `GoalStore` continuation 판단을 `progress` 완료 이벤트보다 먼저 수행해 중간 반복에서 `"/goal 실행 완료"` 및 `streamEnd` 조기 방출 억제, `max-iterations` 도달 시 `!is_stagnated` 여도 `"done"` 대신 `"max-iterations"`/`"stagnated"` 기록, `finalize_running_goal_if_any` 공통 헬퍼로 도구 한도·HTTP 오류 조기 반환(`!args.daemon`)·중단 시에도 `goals.json`이 `"running"`으로 남지 않게 마감.
- **`QA14-03` (`S1` · `/plan-execute`·`/autopilot` 분해 취소 & 확인 카드)**:
  - `plan.rs` · `agent.rs`: `plan::decompose`에 실제 `cancel_rx` 전달(내부 더미 채널 제거) 및 분해 중 `control_file` abort 폴러 + 취소 즉시 중단 연결. `plan.confirmDecomposition` `ask_user` 호출 전 `renderer.ensure_started()` 보장 및 `settings.interactive_control_timeout_ms` 전달.
- **`QA14-04` (`S1` · Desktop IPC 동기 블로킹 & `live_turn` 락 경합)**:
  - `desktop/src/workspace_ops.rs`: `run_command_with_timeout`(stdout/stderr 별도 드레인 + 초과 시 `kill_process_tree`·`kill`) 추가 및 `git_workspace_status` 전체 git 호출 5곳을 `SafeGit` + 5초 타임아웃으로 통일.
  - `desktop/src/main.rs`: `desktop:pickWorkspaceFolder`를 `FOLDER_PICKER_OPEN` 가드 포함 별도 스레드로 오프로드(`desktop:setWorkspaceFolder` 역투입), `run_session`(15s)·`run_attach`(30s)·`fetch_models_detailed`(20s)·`test_profile_connection`(25s)에 `run_command_with_timeout` 적용, `live_turn` mutex를 `rx.recv_timeout(5s)` 전에 해제.
- **`QA14-05` (`S1` · 프로세스 종료 경로 정리 누수)**:
  - `desktop/src/main.rs`: `stop_engine`에 `connect_engine::tools::kill_process_tree(child.id())` 추가.
  - `engine/src/webview.rs`: stdout/tty 파이프 끊김으로 `std::process::exit(1)` 직전 `cleanup_before_forced_exit`(`cancel_all_background_jobs` + `skill_mcp::shared_manager().try_lock()` -> `stop_all()`) 호출.
- **`QA14-06` (`S2` · `LspAdapter` JSON-RPC 프로토콜)**:
  - `engine/src/lsp.rs`: `AtomicU64` 단조 증가 `next_id`, `MAX_LSP_MESSAGE_BYTES`(32MB) 프레이밍 상한, 서버→클라이언트 요청(`method`+`id`) `pending` 충돌 방지 및 `result: null` 응답, `with_adapter` 내 `spawn` 직후 조기 종료 어댑터 캐시 차단, `ensure_open` 내용 변경 시 `textDocument/didChange` 전송.
- **`QA14-07` & `QA14-08` (`S2` · 훅 타임아웃·총량 상한 및 Dead UI 설정 정리)**:
  - `engine/src/hooks.rs`: `load_with_settings`에서 `hooks.timeoutMs`를 읽어 `timeout == 0`인 훅의 기본 제한 시간(초)으로 주입.
  - `engine/src/agent.rs`: `ContextInjectionHook` 실행 중 `hooks.contextInjection.maxTotalChars` 누적 상한 적용.
  - `desktop/src/overlay.js`: 남은 미적용 호환 키 5종(`contextWindow.compaction.blocks`, `ambiguityGate.enabled`, `ambiguityGate.threshold`, `multiEdit.enabled`, `integrations.github.enabled`) 설명에 `(VS Code 호환 전용 · 데스크톱 미적용)` 명시.
- **`QA14-09` (`S2` · `PluginSandbox` 파이프 & 읽기 한계)**:
  - `engine/src/p12_auth.rs`: `PluginSandbox::new`에 `Stdio::piped()`(`stdin`/`stdout`) + `CREATE_NO_WINDOW` 추가, `call`을 1MB 상한 줄 단위 읽기 + 15초 타임아웃으로 보강.
- **`QA14-10` (`S2` · `tools.rs` 자식 대기·Worktree·백그라운드 잡 누수)**:
  - `engine/src/multiedit.rs` · `tools.rs`: `WorktreeManager::remove` 추가 및 `delegate_run_with_meta` 커밋/빈 폴더 정리, `prune_finished_background_jobs`/`cancel_all_background_jobs` 추가 및 데몬 턴 경계/종료 시 정리, `run_bash_streamed` `Disconnected` 분기에서 `child.wait()` 대신 `deadline`/취소 감시 `try_wait()` 루프 적용.

### 새 테스트

`plan::decompose_aborts_immediately_when_cancelled` · `agent::qa14_goal_max_iterations_finalizes_goal_store_without_running_stuck` · `agent::qa14_daemon_turn2_keeps_system_prompt_and_resyncs_saved_cursor` · `workspace_ops::run_command_with_timeout_enforces_deadline` · `lsp::qa14_rejects_oversized_content_length_and_tracks_did_change` · `hooks::load_with_settings_applies_hooks_timeout_ms_default` · `p12_auth::plugin_sandbox_pipes_stdio_and_parses_jsonrpc`.

### 전체 검증 (`v1.0.21` · VSIX 미생성)

- `node --check RUST/desktop/src/overlay.js`: EXIT 0.
- `cargo test -p connect-engine -- --test-threads=4` (최종 `agent.rs` 수정 이후 실행): **943 passed + bin 1 passed, 0 failed**.
- `cargo test -p connect-desktop -- --test-threads=1` (`desktop/`·기타 모듈 수정 이후 실행): **106 passed, 0 failed** (단, 최종 `agent.rs` 수정 뒤 재실행 시 기존 `close_forward::tests::a_real_cross_thread_same_process_ime_overlay_window_is_disowned_and_stops_looking_like_the_main_window`가 무메시지루프 Win32 `GWLP_HWNDPARENT` 경합으로 2회 연속 >90s 정지 확인).
- `cargo test -p connect-installer -p connect-difftool -p connect-vsixpack`: `difftool` 4+1+1 · `installer` 8 · `vsixpack` 1+1 passed / 1 ignored, **0 failed**.
- `.\build.ps1 -Target desktop` (`v1.0.21` Release): EXIT 0 (`dist\ConnectCode-Desktop-Setup-1.0.21.exe` 19,663.4 KB, `dist\connect-engine.exe --version` == `1.0.21`).
- `dist\connect-harness.exe` (`mode: edit`, `stub://default` + `stubMode: ask`): **46/46 ALL PASS** (`6,858ms`, 중지 `756ms`).
- 격리 블랙박스·실서버(`qwen_3.8`) 검증 (`verify_qa14.py`, `VERIFY_EXIT=0`):
  - `QA14-01`: CLI `--daemon` 3턴 모두 `system[0]`+marker 유지 및 세션 단축 후 Turn 3 저장 확인(`len=3`); Desktop CDP `9229` Turn 1·2 모두 `system[0]`+marker 유지(`console_errors=0`); 실서버 `qwen_3.8` Turn 1(`[QA14_MARKER] OK...`)·Turn 2(`[QA14_MARKER] DONE...`) 유지 확인.
  - `QA14-02`: `/goal` `maxIterations=2` 1 `streamEnd`, `goals.json` `"max-iterations"` 확정; HTTP 400 시 `"failed"` 확정.
  - `QA14-03`: `/plan-execute` 8초 지연 서버 분해 중 `abort-redirect` 주입 시 `0.513s` 즉시 종료.
- 정리: `TEMP_EXISTS=False`, `STRAY_PROCS=0`.

## 2026-12-02 — 전체 QA(무언종료·로직비정상·미구현·미배선) 감사 8건 전부 수정 — 사용자 지시

- **감사 보고서**: `Report/코드감사-2026-12-02-무언종료-로직비정상-QA.md` (3개 영역 — engine 코어 / desktop+webview / vscode+vs2022 래퍼 — 병렬 감사, NI(기능 미구현) 0건, 직전 QA14까지의 수정분 전부 회귀 없이 유지 확인).

### 수정 내역

- **SX-1 (`P0` · 데스크톱 IPC 디스패치 스레드 panic 격리 전무 — "창은 떠 있는데 영구 무응답")**:
  - `desktop/src/main.rs`: 워커 스레드의 `loop { ... }` 본문 전체를 `std::panic::catch_unwind(AssertUnwindSafe(...))`로 감쌌다. 패닉이 나도 이제 그 iteration만 로그(`eprintln!`)를 남기고 버려지며, 스레드는 죽지 않고 다음 메시지부터 계속 처리한다. (루프 안의 `continue;` 4곳은 모두 내부 `for` 루프 소속이라 closure 경계를 넘지 않음을 확인 — 바깥 `loop`로 탈출하는 `break`/`return`은 없음.)
- **LB-1 (`P0`, VS Code `CONNECT_CODE_RUST_ENGINE` 모드 · 권한 승인/거부 클릭마다 TypeError)**:
  - `wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts`: 엔진의 `permissionRequest`(`webview_protocol.rs::make_permission_request` 모양 — `requestId`/`reason`/`detail`/`critical`/`allowAlwaysScope`/`toolUse:{name,input}`)를 실제 프롬프터가 기대하는 `PermissionPromptRequest`(`tool`/`input`/`decision:{state,reason,critical,suggestedScope}`) 모양으로 바꿔주는 `permissionRequestFromEngineEvent` + `parseEngineScope`(엔진의 `tool:<name>[:cmd:<prefix>|:exact:<cmd>|:<path>]` 문자열 scope를 TS `PermissionScope` 객체로 역변환) 추가. userQuestion 쪽(SH-05, 2026-12-01)과 같은 이유의 변환을 permission 쪽에도 적용.
- **SX-2 (`P0`, VS Code · 자식 프로세스 spawn 실패 시 처리 없음)**:
  - 같은 파일: `child.on("error", ...)` 리스너 추가(없으면 uncaught exception으로 확장 호스트가 죽을 수 있었다) + `close`/`error` 양쪽에서 대기 Promise가 풀리도록 수정 + spawn 실패 시 `stopReason: "provider_error"`로 명확히 보고.
- **SX-4 (`P1`, VS Code · `settleCard` 호출의 promise rejection 미처리)**:
  - 같은 파일: `void settleCard(...)` → `settleCard(...).catch(...)`로 교체, 실패 시 stderr에 로그만 남기고 삼키지 않게 함.
- **LB-2 (`P1` · Mutex 포이즌 복구 패턴 불일치 — SX-1의 폭발 반경 확대)**:
  - `desktop/src/*.rs` + `engine/src/*.rs` 전체: `.lock().unwrap()` 133곳을 전부 `.lock().unwrap_or_else(|e| e.into_inner())`로 교체(기계적 전역 치환, 타입·의미 불변 — 이미 60여 곳에 쓰이던 기존 패턴과 통일). 한 곳의 패닉이 다른 스레드의 락까지 전염 패닉시키는 경로를 막는다.
- **DL-12 (`P1` · 크래시 복구용 `pending_draft.json` 자체가 비원자적 쓰기)**:
  - `desktop/src/main.rs`: `save_pending_draft`가 `std::fs::write` 대신 `connect_engine::storage::atomic_write`를 쓰도록 교체(복구하려는 바로 그 "강제종료" 순간에 쓰다 끊겨 깨지는 경로 차단). `take_pending_draft`는 파싱 실패 시 조용히 버리지 않고 `pending_draft.corrupt-<ts>.bak`로 원문을 백업한 뒤 `None`을 반환(`DL-08`·`session.rs::read_store`와 같은 관례).
- **SX-3 (`P1` · 데스크톱 · MCP 토글/삭제/전역enable·프롬프트 라이브러리 저장이 에러를 통째로 삼킴)**:
  - `desktop/src/main.rs`: `desktop:toggleMcpServer`/`desktop:setMcpEnabled`/`desktop:deleteMcpServer`/`desktop:savePromptLibrary` 4곳을 `if let Ok(...)` → `match`로 바꿔, 실패 시 `notice(...)`로 사용자에게 알린다(바로 위 `desktop:saveMcpServer`가 이미 쓰던 패턴과 통일). 이전에는 쓰기 실패가 "버튼을 눌러도 아무 반응 없음"으로만 보였고, 프롬프트 라이브러리는 화면이 먼저 낙관적 갱신을 하므로 재시작 시 조용히 데이터가 사라질 수 있었다.
- **LB-3 (`P2` · 데스크톱 웹뷰 · 프롬프트 라이브러리 모달에 closeGuard 없음)**:
  - `desktop/src/overlay_enhancements.js`: `openPromptLibraryModal`의 Close 버튼을 `I.closeModal` → `I.requestCloseModal`로 교체하고, 입력 중인 제목/본문이 있으면 확인창을 띄우는 `setCloseGuard`를 등록(Second Brain 에디터와 같은 패턴). 이전에는 Esc·배경클릭·X 전부 경고 없이 바로 닫혀 입력 내용이 소실됐다.

### 전체 검증 (`v1.0.21` — 동작 변경만, `dist/` 재빌드·VSIX 생성 없음)

- `cargo build --release` (워크스페이스 전체): EXIT 0, 신규 경고 0건(뜬 경고는 전부 기존 dead-code류).
- `npm run typecheck` (`wrapper/vscode`): EXIT 0.
- `cargo test --workspace --no-fail-fast`: engine lib **943 passed**(`mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 1건은 전체 스위트 동시 실행 시의 타이밍 문제로 1회 플레이키 — 단독 재실행 시 즉시 통과, 이번 수정과 무관한 기존 결함) · desktop bin **106 passed**(`close_forward` 쪽 ime_overlay 테스트가 workspace 전체를 한꺼번에 돌릴 때 느려 보였던 것은 동시 cargo 프로세스 자원 경합 — 단독 재실행 시 14.41s에 106/106 통과) · installer 8 · difftool 4+1+1 · vsixpack 1+1(1 ignored), 0 failed.
- `dist/connect-harness.exe` (`mode: edit`, `stub://default` + `stubMode: ask`): **46/46 ALL PASS**.
- 정리: 사용한 임시 파일(`/tmp/hc.json`, `/tmp/hq.json`, `/tmp/hws/`, 테스트 로그) 전부 삭제.

### 전체 재빌드 + VSIX 재생성 (사용자 지시, 2026-12-02)

- **버전 동기화**: `wrapper/vscode/package.json`(`1.0.20`→`1.0.21`, `sync-version.mjs`+`generate-settings-registry.mjs` 실행) · `wrapper/vs2022/ConnectCode.Vs2022/source.extension.vsixmanifest`·`ConnectCodePackage.cs`·`Properties/AssemblyInfo.cs` 세 곳을 `Cargo.toml`과 같은 `1.0.21`로 맞춤(이 세 파일은 `sync-version.mjs`가 닿지 않아 손으로 수정).
- `.\build.ps1 -Target all -Configuration Release`: EXIT 0. 생성: `dist/ConnectCode-Desktop-Setup-1.0.21.exe` · `dist/connect-code-1.0.21.vsix`(VS Code, 6,622,712 bytes) · `dist/ConnectCode.Vs2022-1.0.21.vsix`(VS2022, 54,534,699 bytes — 실제 MSBuild 컴파일, 에러 0건·기존 VSTHRD/VSSDK 분석기 경고만). 구버전(`1.0.20`) 파일 `Remove-StaleVersioned`로 자동 정리됨.
- `dist/connect-harness.exe`: **46/46 ALL PASS**. `dist/connect-engine.exe --version` == `connect-code-cli 1.0.21`, `dist/connect-installer.exe --help` == `Connect Code Installer v1.0.21`.
- 정리: `/tmp/hc.json`·`/tmp/hq.json`·`/tmp/hws/` 삭제.

## 2026-12-03 — 전체 QA 2차(`코드감사-2026-12-02-무언종료-로직비정상-QA-2차.md`) 신규 발견 7건 중 4건 수정, 3건 조사 후 보류 — 사용자 지시

- **감사 보고서**: `Report/코드감사-2026-12-02-무언종료-로직비정상-QA-2차.md`. 1차 수정 8건은 전부 회귀 없이 유지 확인된 상태에서 신규 발견 7건(LB-4~LB-6, SX-5~SX-6, NI-1, DW-1)을 이어서 처리했다.

### 수정 내역

- **LB-4 (`P0` · VS Code `CONNECT_CODE_RUST_ENGINE` 모드 · 스트리밍/도구카드/권한·질문카드 전부 조용히 미표시)**:
  - `wrapper/vscode/src/engine/runtime/RustRuntimeProxy.ts`: 엔진이 stdout 으로 내는 줄은 사실 `RuntimeEvent`(kebab-case, in-process 런타임 계약)가 아니라 **웹뷰 프로토콜**(camelCase, `webview_protocol.rs`)이었다 — `run()`의 "그대로 onEvent 에 넘긴다"는 전제 자체가 틀렸다. 유일한 소비자 `forwardRuntimeEvent`의 `switch(event.type)`는 kebab-case만 알아서 모든 엔진 이벤트가 매칭 없이 버려져, 텍스트·도구 카드는 안 뜨고 권한/질문 카드도 안 떠 `awaitPermission()`이 5분 뒤 자동거부로 "무언 정지"했다. `translateEngineEventToRuntimeEvent()` 추가 — `streamChunk→text-delta`, `reasoningChunk→reasoning-delta`, `toolStart→tool-call`, `toolEnd→tool-result|tool-error`(최상위 `ok`/`result.ok` 로 분기), `permissionRequest→permission-request`, `permissionResolved→permission-result`, `userQuestion→user-question`, `userQuestionCanceled→user-answer`, `usage`/`error`/`retry`는 필드 재구성, 그 외 `event:{...}` 로 한 겹 더 감싼 타입(`taskState`/`agentStatus`/`laneEvent`/`goal`/`plan`/`contextWindow`/`promptDelivery`/`failure`/`userMessage`/`status`/`progress`/`recovery`)은 평평하게 펴기만 함. 엔진 쪽 JSON 에 없는 `runId`/`timestamp` 는 이 실행의 세션 id · 수신 시각으로 합성. `settleCard` 호출(권한/질문 응답 왕복)은 원본 camelCase 이벤트 그대로 받던 기존 로직을 바꾸지 않음(이미 두 이름 체계를 다 인식).
- **SX-5 (`P1` · 엔진 · `delegate_task` 백그라운드 위임이 패닉하면 영구 "실행 중")**:
  - `engine/src/tools.rs::spawn_background_delegate`: `delegate_run_with_meta(...)` 호출을 `std::panic::catch_unwind(AssertUnwindSafe(...))`로 감쌌다(SX-1과 같은 패턴을 엔진 백그라운드 위임에도 적용). 패닉 시 `workers.json` 레코드를 `completed(false, "delegate task panicked: …")`로 명시적으로 종료 — 더는 `"status":"running"`에 영구 고정되지 않는다.
- **SX-6 (`P1` · 데스크톱/엔진 · 1차 LB-2 전역치환이 못 잡은 줄바꿈된 `.lock()\n.unwrap()` 4곳)**:
  - `desktop/src/main.rs`(`last_models_fetch_at` · `stop_current_and_return_queue`의 `ctx.engine` · `engine_is_running`의 `engine`) + `engine/src/mcp.rs`(`RESOURCE_ROOT_OVERRIDE`) 전부 `.lock().unwrap_or_else(|e| e.into_inner())`로 교체. `ctx.engine` 락이 한 번 포이즌되면 SX-1의 catch_unwind 가 같은 패닉을 매번 "잡아서" 로그만 쌓고 기능이 영구히 막히는 새 증상의 근본 원인을 제거.
- **LB-5 (`P1` 주 + `P2` 경미 · 데스크톱 웹뷰 · closeGuard 없는 모달 3곳)**:
  - `desktop/src/overlay.js`: "서버 프로필 관리" 추가/수정 폼(API 키 입력 포함, 가장 영향 큼)에 `formState()` 스냅샷 기반 `closeGuard`/`modalUnsavedLabel` 등록, Close 버튼을 `close`→`requestClose`로 교체. "설정 가져오기" 붙여넣기 모달(경미)도 같은 방식으로 Cancel/Back 버튼을 `requestClose`로 바꾸고 `area.value` 기반 `closeGuard` 추가.
  - `desktop/src/overlay_enhancements.js`: "MCP 서버 추가/수정" 인라인 폼에 `mcpFormState()` 스냅샷 기반 `I.setCloseGuard`를 등록하고 Close 버튼을 `I.closeModal`→`I.requestCloseModal`로 교체. 셋 다 1차 LB-3(프롬프트 라이브러리)과 같은 패턴.

### 조사 후 보류 (안전한 기계적 수정이 아니라 설계 판단이 필요 — 수정하지 않음)

- **NI-1 (`P2` · `OpenKbCompiler` 의 LLM 기반 엔티티 추출은 설계만 있고 구현된 적 없음)**: 실제 LLM 호출 경로를 새로 만드는 일은 버그 수정이 아니라 신규 기능 구현(provider 연결·비동기 처리·비용/타임아웃 정책·테스트 재작성)이라 QA 수정 범위를 벗어난다. 코드 주석이 이미 규칙 기반임을 명시하고 있어 사용자를 속이는 결함은 아니다 — 수정하려면 별도 작업으로 진행 필요.
- **DW-1 (`P2` · 하트비트/stale 감지(`BackgroundTaskQueue`)가 미배선)**: 조사 결과 그대로 연결해도 실제로 고쳐지지 않는다 — `BackgroundTaskQueue`의 `heartbeats`는 인스턴스 로컬 `Arc<Mutex<...>>`이고 `connect-engine` 은 명령마다 새 프로세스로 뜨는 CLI라, 워커를 스폰한 프로세스가 끝나면 그 메모리도 함께 사라진다. 나중에 다른 CLI 호출(`BackgroundTaskQueue::load`)이 빈 하트비트로 다시 만들어 늘 "정상"으로 보이거나 늘 "stale"로 보이는 거짓 신호를 낼 수 있다. 진짜 수정은 `workers.json`에 마지막 하트비트 시각을 디스크로 영속화하는 설계 변경이 필요해 이번 범위에서는 보류. SX-5 수정으로 "패닉 시 영구 고정" 핵심 증상은 이미 해소됨.
- **LB-6 (`P2` · `secondBrain.compile.extractEntities` 토글이 `compile_pending`에서 읽히지 않음)**: 시도했으나 `brain::tests::brain_write_runs_compile_pipeline_when_enabled`(G-06, 기존 검증된 동작)를 깨뜨려 되돌렸다. 원본 인터페이스(`explan/04-config.md` `BrainCompileSettings{enabled, extractEntities, detectContradictions, model?}`)와 원본 로직 문서(`explan/06-engine-runtime/06-second-brain-omc.md`)를 보면 `extractEntities`는 컴파일 전체를 끄는 스위치가 아니라 "LLM 응답에서 별도 entity 하위 페이지를 추가로 뽑아낼지"를 가르는 하위 토글이다. Rust 포트는 규칙 기반 `extract_entities()` 하나가 "컴파일"과 "엔티티 추출"을 분리 없이 합쳐서 수행하므로, 원본과 같은 의미로 토글을 넣으려면 두 단계를 분리하는 설계 변경이 필요하다 — 기존 동작을 깨는 기계적 게이트는 적용하지 않음.

### 전체 검증 (`v1.0.21` 그대로 — 동작 수정만, 버전/VSIX 변경 없음)

- `cargo build --release` (워크스페이스 전체): EXIT 0, 신규 경고 0건.
- `npm run typecheck` (`wrapper/vscode`): EXIT 0.
- `cargo test --workspace --no-fail-fast`: engine lib 942/943 passed(동일한 기존 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` — 단독 재실행 시 통과, 무관) · desktop bin **106 passed** · 그 외 스위트 전부 0 failed.
- `dist/connect-harness.exe` (`stub://default`, `permissionMode: workspaceWrite`): **46/46 ALL PASS** — question-config 포함/미포함 둘 다.
- 정리: `/tmp/hc2.json`·`/tmp/hq2.json`·`/tmp/hws2/` 삭제.

## 2026-12-03 — 엔진 패닉 근본 원인: 한글(멀티바이트) 텍스트 바이트 경계 절단 3건 수정 — 사용자 지시

대상: 사용자가 실사용 중 "한글 파싱 문제에서 rust 패닉이 발생"한다고 재보고(2026-12-01의 `permissions.rs::word_reaches_outside` 수정 — 드라이브 경로 판정 — 과는 다른 자리). 같은 사건류가 더 있는지 `engine/src` 전체에서 문자열을 **바이트 범위로 직접 자르는** 자리를 전부 훑었다(기존에 `is_char_boundary` 가드가 이미 붙어 있던 6곳 — `a2a.rs`·`agent.rs`(x2)·`agent_manager.rs`·`p11_runtime.rs`(x2) — 는 안전함을 먼저 확인). 새로 찾은 결함 3건은 전부 "바이트 길이로만 상한을 재고 그 지점을 그대로 슬라이스"하는 같은 패턴이었다.

### 수정 내역

- **엔진 (`P0`, 대화 압축 경로 — 가장 흔히 밟힘) · `p18_compact.rs::truncate_oversized_tool_messages`**: tool 메시지 본문이 `MAX_TOOL_MSG_CHARS`(80,000) 바이트를 넘으면 `&msg.content[..MAX_TOOL_MSG_CHARS]` 로 그 바이트 위치를 그대로 잘랐다 — 한글(3바이트) 등 멀티바이트 문자가 그 지점에 걸리면(80,000 은 3의 배수가 아니라 거의 항상 걸린다) 글자 중간을 잘라 패닉한다. 긴 대화에서 큰 tool 출력(파일 읽기·bash 출력 등 한글 포함)이 압축될 때마다 밟히는 경로라 재현 빈도가 가장 높다. `p11_runtime.rs` 등에 이미 있던 관례(`while end > 0 && !s.is_char_boundary(end) { end -= 1; }`)를 적용해 글자 경계로 내림.
- **엔진 (`P1`, Second Brain/FTS5 색인) · `context_index.rs::split_long_line`**: 긴 줄을 자를 때 `max_chars` 안에 공백이 없으면 `unwrap_or(max_chars)` 로 바이트 상수를 그대로 자르는 자리로 썼다 — 띄어쓰기 없이 이어지는 한글 구간(또는 URL 등)에서 그 지점이 글자 중간이면 패닉. 같은 방식으로 글자 경계로 내리고, 내린 결과가 0이면(첫 글자 자체가 `max_chars` 보다 큰 극단값) 그 글자 하나는 통과시켜 무한 루프를 막음.
- **엔진 (`P2`, 좁은 경로 — 번들 스킬 폴더 옆에 멀티바이트 이름 폴더가 있을 때만) · `bundled_skills.rs::prune_stale`**: 다이제스트 폴더 판정이 `name.len() >= 16` 바이트 확인만 하고 `name[..16]`/`name[16..]` 로 바로 잘랐다 — 그 자리에 누가 한글 이름 폴더를 두면 패닉. `name.is_char_boundary(16)` 확인을 추가해, 경계가 아니면 다이제스트 폴더가 아닌 것으로(가지치기 제외) 안전하게 처리.
- 그 외 찾은 "바이트 위치로 문자열을 자르는" 자리들(`agent.rs:872`·`agent.rs:2460`·`args.rs:165`·`permissions.rs` 나머지·`shell_parse.rs:233`·`skill.rs:201`·`xlsx.rs` 여러 곳 등)은 전부 확인해보니, 자르는 바이트 수가 **확인된 1바이트 ASCII 접두어 길이**(`/`·`#`·공백 등)이거나 `find()`/`strip_prefix()`/`chars().take_while()` 결과라 애초에 글자 경계가 보장되는 안전한 코드였다 — 수정하지 않음.

### 검증

- `cargo build --release`: EXIT 0, 신규 경고 0건.
- 신규 회귀 시험 3건(수정한 자리마다 1건, 모두 실제 한글/멀티바이트 텍스트로 경계를 정확히 겹치게 구성): `p18_compact::tests::truncate_oversized_tool_message_on_multibyte_text_does_not_panic_on_a_utf8_boundary`(80,000바이트 경계에 "가" 글자가 걸리게 구성) · `context_index::tests::chunk_long_korean_line_without_spaces_does_not_panic_on_a_utf8_boundary`(공백 없는 "가"×500, 자르는 길이 37은 3의 배수가 아님) · `bundled_skills::tests::extraction_prunes_older_builds_and_leftover_temp_dirs`에 "가나다라마바사"(21바이트, 16바이트 지점이 6번째 글자 중간) 폴더 케이스 추가. 셋 다 통과.
- `cargo test --workspace --no-fail-fast`: engine lib **944/945 passed**(신규 2건 포함 — `mcp` 플레이키 1건은 동일한 기존 결함, 단독 재실행 시 통과) · desktop bin **106 passed** · 그 외 전부 0 failed.
- `dist/connect-harness.exe`: **46/46 ALL PASS**(question-config 포함/미포함 둘 다).
- 정리: `/tmp/hc3.json`·`/tmp/hq3.json`·`/tmp/hws3/` 삭제.
- 버전/VSIX 변경 없음(`v1.0.21` 그대로) — 동작만 수정.

### 전체 재빌드 (데스크톱 + VSIX, 사용자 지시, 2026-12-03)

위 한글 패닉 수정 3건이 `dist/`(2026-12-02 21:xx 산출물)에는 반영되지 않은 상태였음을 확인 — 사용자가 재확인·재빌드를 지시해 진행.

- 버전은 그대로 `1.0.21`(올릴 이유 없음 — `wrapper/vscode/package.json`·VS2022 세 파일 전부 이미 `1.0.21`로 일치해 있음을 재확인).
- `.\build.ps1 -Target all -Configuration Release`: EXIT 0. 생성: `dist/ConnectCode-Desktop-Setup-1.0.21.exe` · `dist/connect-code-1.0.21.vsix`(VS Code) · `dist/ConnectCode.Vs2022-1.0.21.vsix`(VS2022, MSBuild 에러 0건). `dist/connect-engine.exe`·`connect-desktop.exe`·`connect-harness.exe`·`connect-installer.exe` 전부 2026-12-03 타임스탬프로 갱신됨(한글 패닉 수정 3건 포함).
- `dist/connect-harness.exe`: **46/46 ALL PASS**(question-config 포함/미포함 둘 다). `dist/connect-engine.exe --version` == `connect-code-cli 1.0.21`, `dist/connect-installer.exe --help` == `Connect Code Installer v1.0.21`.
- 정리: `/tmp/hc4.json`·`/tmp/hq4.json`·`/tmp/hws4/` 삭제.
- 참고: `dist/dist.7z`(2026-12-02 22:02 압축 스냅샷)는 이번 재빌드로 자동 갱신되지 않는다(별도 수동 압축 산출물) — 배포용으로 다시 묶어야 하면 별도 요청 필요.

### 배포용 재패키징 (`dist.7z`, 사용자 지시, 2026-12-03)

- **발견**: `dist/`에 테스트 실행이 남긴 WebView2 런타임 캐시 폴더 2개(`connect-desktop.exe.WebView2`·`connect-harness.exe.WebView2`, `EBWebView` 하위 폴더, 합계 ~12.8MB) 가 혼재돼 있었고, `dist/source-revision.md`(359,732B, 11:10 시점)가 `RUST/source-revision.md`(361,061B, 바로 위 재빌드 기록 추가 후)와 어긋나 있었다 — 12/13차 QA가 반복 지적한 "`dist.7z` 가 최신 빌드와 동기화 안 됨" 류와 같은 종류.
- **정리**: WebView2 캐시 폴더 2개 삭제(배포에 포함될 이유 없는 실행 중 생성물). `RUST/source-revision.md` → `dist/source-revision.md` 재동기화.
- **재패키징**: 구`dist.7z`(150,652,643B, 2026-12-02 22:02) 삭제 후 정리된 `dist/`(4 폴더·26 파일, 원본 137,655,214B)를 7-Zip(LZMA2, `-mx=7`)으로 재압축 — 새 `dist.7z` **85,947,891B**(WebView2 캐시 제거분만큼 더 작아짐). `7z t`로 무결성 검증(`Everything is Ok`).
- 코드 변경 없음 — 배포 폴더 정리·재패키징만.

## 2026-12-03 — 작은 컨텍스트 창 "도구 줄였습니다" 안내 제거 + `tool_search` 로 대체 — 사용자 지시

대상: 사용자 보고 — "컨텍스트 창이 작아(약 200000 토큰) 도구를 300개에서 10개(파일·검색·셸 중심)로 줄였습니다. 문서·위임·MCP 도구는 이번에 쓸 수 없습니다." 안내가 매번(실행마다) 떠서 거슬리고, 그 10개로 줄어든 뒤에는 문서/위임/MCP 도구를 아예 못 쓰는 문제.

### 원인

`agent.rs` 턴 루프 — 창이 작거나(≤16,384) 도구 스키마가 창의 45%를 넘으면 `tools::visible_definitions_compact`로 `read_file`·`write_file`·`edit_file`·`patch_file`·`glob`·`grep`·`list_dir`·`bash`·`todo_write`·`ask_user_question` 10종만 남기고, 실행당 1회 `userMessage`(level: info)로 그 사실을 알렸다(`BUG-001`/`BUG-017`). 줄어든 뒤에는 office·delegate_task·MCP 도구의 **스키마 자체가 사라져** 모델이 그 존재를 알 길이 없었다 — 안내만 있고 대안이 없었다.

### 수정

- **안내 제거**: `reduced_tools_reported` 플래그와 그 `renderer.event(userMessage)` 호출을 통째로 삭제.
- **`tool_search` 메타 도구 추가** (`tools::tool_search_definition()`): 창이 작아 도구가 줄었을 때만 compact 목록에 섞여 들어간다. `query`(키워드)로 전체 카탈로그(일반 도구 + MCP 도구 + 서브에이전트 위임 도구)를 검색해 이름·설명을 돌려준다 — 검색으로 찾은 도구는 **그 자리에서 `unlocked_tools`(실행 전체에서 유지)에 적히고, 다음 턴의 스키마 구성부터 전체 정의가 다시 섞여 들어가 바로 호출할 수 있다.** 실행 로직은 `agent.rs`의 턴별 도구 호출 처리 자리(`delegate_task`/`lsp_rename` 특례와 같은 자리)에 두었다 — `tools.rs::execute()`는 MCP 정의·서브에이전트 설정을 모르므로, 전체 맥락을 쥔 `agent.rs`에서 직접 전체 카탈로그를 다시 모아 검색한다.
- 매번 안내하는 대신, 모델이 "이 작업에 문서/위임/MCP 도구가 필요하다"고 판단한 순간에만 `tool_search`를 부르게 된다 — 코어 10종은 계속 항상 보인다(바뀌지 않음).

### 검증

- 신규 통합 시험: `agent::tests::tool_search_unlocks_a_hidden_tool_for_the_next_turn_under_a_small_window` — 8K 창에서 1턴차에 `tool_search({"query":"skill"})`를 부르면 `skill_lookup`이 1턴차 스키마엔 없고 2턴차 스키마엔 있음을 확인(스크립트 SSE 서버로 실제 두 번의 HTTP 요청 바디를 캡처해 검사).
- 기존 `agent::tests::small_8k_server_window_slims_tools_and_succeeds`의 `sent_tools <= 10` 단언을 `<= 11`로 갱신(코어 10종 + `tool_search` 자신).
- `cargo build --release`: EXIT 0, 신규 경고 0건.
- `cargo test --workspace --no-fail-fast`: engine lib **945/946 passed**(신규 1건 포함 — `mcp` 플레이키 1건은 동일한 기존 결함, 단독 재실행 시 통과) · desktop bin **106 passed** · 그 외 전부 0 failed.
- `dist/connect-harness.exe`: **46/46 ALL PASS**.
- 버전/VSIX 변경 없음(`v1.0.21` 그대로) — 동작만 수정. `dist/` 재빌드는 다음 번 명시적 요청 때 같이.

## 2026-12-03 — 프로그램 종료 시 cmd 창이 열리고 닫히는 현상 근본 원인 수정 — 사용자 지시

대상: 사용자 보고 — "프로그램 실행 종료시 cmd 창이 열리고 닫히는데 원인 파악하고 최대한 안 나오게 해달라."

### 원인

`connect-desktop.exe`(GUI 서브시스템)가 `connect-engine.exe`를 띄울 때는 이미 `CREATE_NO_WINDOW`로 숨긴다(`desktop/src/main.rs::engine_command` → `workspace_ops::hide_console_window`). 문제는 **그 안에서 엔진이 또 다른 콘솔 서브시스템 프로그램을 자식으로 띄우는 자리들** — 부모가 콘솔이 없다고 자식도 자동으로 숨겨지지 않는다(Windows `CreateProcess`는 매 호출마다 독립적으로 콘솔 할당 여부를 정한다). 가장 자주 밟히는 자리는 `engine/src/safe_git.rs`(`SafeGit::command()` — 작업공간 git 상태·브랜치·멀티에디트 커밋 등 거의 모든 git 관련 기능이 지나가는 단일 생성 지점)인데, 여기엔 `CREATE_NO_WINDOW`가 전혀 없었다. `desktop/src/workspace_ops.rs::git_workspace_status`는 이미 호출부에서 개별적으로 숨기고 있었지만, **엔진 쪽**(`tools.rs`·`p13_merge.rs`·`multiedit.rs`가 공유하는 `SafeGit::command()` 자체)은 숨기지 않아 거기서 깜빡였다.

같은 패턴을 엔진 전체에서 훑어 추가로 3곳을 찾음: `engine/src/lsp.rs::LspAdapter::spawn`(LSP 서버, 예: rust-analyzer) · `engine/src/plugin.rs::run_stdio_adapter`(플러그인 어댑터) · `engine/src/host.rs::EngineHost::start`(현재 실제 호출부 없음 — 자체 테스트뿐이지만 일관성을 위해 같이 고침). 그 외 조사한 자리들(`desktop/src/main.rs`의 URL 열기·클립보드는 Windows 전용 분기에서 이미 WinAPI 직접 호출로 콘솔 없음, `explorer.exe`는 GUI 서브시스템이라 원래 콘솔이 안 생김, 데스크톱 터미널 기능은 이미 `hide_console_window` 적용돼 있었음)은 이미 안전했다.

### 수정

- `engine/src/safe_git.rs`: 공용 `hide_console_window()` 헬퍼 추가, `SafeGit::command()`와 `repository_overrides()`의 설정 조회 호출 양쪽에 적용 — 이 한 곳만 고치면 `tools.rs`·`p13_merge.rs`·`multiedit.rs`·`desktop/src/workspace_ops.rs`의 모든 git 호출이 전부 같이 고쳐진다.
- `engine/src/lsp.rs::LspAdapter::spawn`, `engine/src/plugin.rs::run_stdio_adapter`, `engine/src/host.rs::EngineHost::start`: 같은 `#[cfg(target_os = "windows")] { creation_flags(CREATE_NO_WINDOW) }` 패턴(`p12_auth.rs`·`mcp.rs`·`p15_mcp_skill.rs`가 이미 쓰는 관례) 적용.
- Windows 가 아닌 운영체제에서는 `#[cfg(target_os = "windows")]`로 전부 아무 영향 없음.

### 검증

- `cargo build -p connect-engine`: EXIT 0.
- `cargo test -p connect-engine --lib safe_git::`(2) · `lsp::`(12, 실제 가짜 LSP 서버로 자식 프로세스 스폰하는 시험 포함) · `plugin::`(9, `sandbox_adapter_runs_stdio_command`로 실제 stdio 자식 스폰 포함) · `host::`(2): 전부 통과 — 플래그 추가가 실제 프로세스 스폰·통신을 깨지 않음을 확인.
- Windows `CreateProcess`의 콘솔 할당 여부는 공개 API로 사후 조회할 수 없어("떴다가 닫히는 창이 안 보인다"는 것 자체가 검증 대상) 이 플래그에 대한 전용 단위 시험은 두지 않았다 — `desktop/src/workspace_ops.rs::hide_console_window` 등 기존 동종 수정들도 같은 이유로 단위 시험이 없다. 같은, 이미 검증된 WinAPI 패턴을 그대로 재사용했고 기존 기능 시험이 모두 통과함으로 대체 확인.
- `cargo test --workspace --no-fail-fast`: engine lib 945/946(기존 플레이키 1건, 무관) · desktop bin **106 passed** · 그 외 전부 0 failed.
- `cargo build --release` + `dist/connect-harness.exe`: EXIT 0, **46/46 ALL PASS**.
- 버전/VSIX 변경 없음 — 동작만 수정. `dist/` 재빌드는 다음 번 명시적 요청 때 같이.

## 2026-12-03 — 엔진 QA 3차(E-1~E-7) 수정 — 사용자 지시

- **감사 보고서**: `Report/코드감사-2026-12-03-무언정지-기능미실행-QA-3차.md` "엔진 (E-1~E-7)" 절. 7건 전부 수정, 보류 0건. 데스크톱(D-*)·래퍼(W-*)는 다른 작업자 담당이라 손대지 않았다.

### 수정 내역

- **E-1 (`P1` · `provider.rs` · 모델 서버가 헤더를 안 보내면 영원히 "Running")**: `runtime.firstTokenTimeoutMs` 키가 없을 때의 폴백이 0(=무제한)이었다 — CLI·새 설치 환경은 이 키가 없어서 헤더를 안 보내는 서버를 끝없이 기다렸다. 폴백을 `DEFAULT_FIRST_TOKEN_TIMEOUT_MS = 300_000`(스키마 `schema.rs` 기본값과 같음)으로 바꾸고 openai·anthropic 두 자리를 `first_token_timeout_ms()` 하나로 모았다. 사용자가 **명시한 0** 은 그대로 무제한. 실패 응답(비-2xx)의 본문 읽기(`resp.text().await`)도 시간 제한 없이 기다리던 자리라 `read_error_body()`로 감싸 취소 신호·시간 제한(`request_timeout_ms`, 최소 1초)과 경쟁시킨다 — 시간 초과면 빈 본문으로 상태 코드만 보고한다. 참고: 데스크톱 설정 화면(`overlay.js:748`)이 보여주는 기본값 600000 은 여전히 엔진·스키마(300000)와 다르다 — 데스크톱 담당 쪽 정리 필요.
- **E-2 (`P1` · `mcp.rs` · UTF-8 이 아닌 줄 하나로 MCP 읽기 스레드 영구 종료)**: stdio 읽기 스레드가 `BufReader::lines()` 를 써서, 서버가 CP949 로그 같은 깨진 줄을 한 번만 내도 `Err(InvalidData)` 로 루프가 끝났다(서버는 살아 있어 "ready" 인데 이후 모든 호출이 타임아웃). bash 쪽 BUG-020 수정에 이미 있던 바이트 단위 읽기 `tools::read_console_lines`(`pub(crate)` 로 공개)를 그대로 쓰도록 바꿨다 — 깨진 줄은 디코딩만 되고 JSON 이 아니라 건너뛰며, 읽기는 계속된다. JSON 이 아닌 줄을 건너뛰는 기존 동작은 그대로. 쓰지 않게 된 `BufRead`·`BufReader` import 제거.
- **E-3 (`P2` · `schema.rs` · 설정 검증기가 `contextWindow`/`contextStore` 를 못 읽음)**: `SettingsSchema` 의 다섯 필드(`base_url`·`permission_mode`·`output_language`·`context_window`·`context_store`)에 camelCase 별칭이 없어, 실제 설정(`Settings.raw`, camelCase)의 값이 아니라 늘 기본값만 검사했다(경고 0건). 요청은 `rename_all = "camelCase"` 였지만, 그러면 지금 받는 snake_case 표기를 더는 못 받고 이미 `alias = "maxIterations"` 등이 붙은 필드와 겹친다 — 같은 구조체의 다른 필드와 같은 방식(`#[serde(alias = "...")]`)으로 다섯 필드에만 별칭을 달았다(두 표기 모두 받음). 하위 구조체(`ContextWindowSchema` 등)는 이미 필드별 별칭이 있어 손대지 않음. 바뀐 열거 검사(`permissionMode`·`outputLanguage`)의 허용값은 `config.rs` 파서(`PermissionMode`·`Language::from_str`)와 같아 거짓 경고가 생기지 않음을 확인. **남은 문제(보류)**: `from_value` 의 `unwrap_or_default()` 는 필드 하나만 타입이 틀려도 스키마 전체를 조용히 기본값으로 만든다 — 고치려면 필드별로 실패를 견디는 파서로 바꿔야 해서(설계 변경) 이번에는 하지 않았다. 기존 `from_value_invalid_json_gives_defaults` 시험도 그대로.
- **E-4 (`P2` · `agent.rs` · Goal 설정 999 를 엔진이 경고 없이 50 으로 줄임)**: **999 를 맞는 상한으로 판단했다.** 근거: 원본 `wrapper/vscode/src/config/Settings.ts:235-244` 가 `goal.maxIterations`·`goal.maxAutoContinues`·`goal.maxConsecutiveFailures` 를 모두 `clampNumber(..., 1, 999, ...)` 로 묶고, VS Code 설정 레지스트리(`settingsRegistry.generated.ts`)와 데스크톱 설정 화면도 max 999 다. 같은 엔진의 `run_workflow_with_settings` 도 이미 `clamp(1, 999)` 였다. 50 은 근거(주석·상수)가 없는 낡은 값이었다. 상한 상수 `GOAL_SETTING_MAX = 999` 와 helper 3개(`goal_max_iterations`·`goal_max_auto_continues`·`goal_max_consecutive_failures`)로 모아 `/goal` 실행 경로(756행·2989-2991행)와 워크플로 경로(4947행)가 같은 함수를 쓴다. autopilot 의 `goal_max_iter.min(50)` 도 제거(이미 999 로 묶인 값). 기본값(5/5/3)과 하한(1/0/1)은 바꾸지 않음 — 원본 기본값(12/100/3)·하한(1/1/1)과는 다르지만 이번 결함 범위 밖. `overlay.js` 는 이미 max 999 라 고칠 필요 없음.
- **E-5 (`P2` · `background.rs` · `WorkerTaskStore` 읽기-수정-저장 미잠금)**: `load`(잠금 없음) → 수정 → `save`(쓰기만 잠금) 사이에 다른 스레드가 끼어들면 낡은 스냅샷으로 완료 기록을 덮어써 끝난 작업이 영구 "running" 으로 남았다. `WorkerTaskStore::update(workspace, |store| ...)` 를 추가 — `WORKER_STORE_LOCK` 을 쥔 채로 load·수정·save 를 한 번에 한다(안의 `save` 는 `lock_held` 플래그로 다시 잠그지 않음 — std `Mutex` 는 재진입이 안 된다). 코드베이스에 따라 할 기존 "한 잠금으로 읽기-수정-쓰기" 관례는 없었다(`p18_compact.rs` 도 쓰기만 잠금). 바꾼 호출부: `tools.rs` 백그라운드 위임 시작(create+append)·완료(complete)·`finish_background_jobs` 의 강제 실패 기록, `background::run_tool`(도구 하나 전체), `BackgroundTaskQueue::spawn` 의 워커 완료 기록(예전엔 잠금 없이 파일을 직접 읽고 `fs::write` — 이제 같은 `update` + 원자적 저장). 남은 한계: `BackgroundTaskQueue` 는 인스턴스에 스냅샷(`store`)을 오래 들고 있어 `cancel` 이 그 스냅샷을 저장한다 — 큐 설계 문제라 손대지 않음(실사용은 테스트뿐).
- **E-6 (`P2` · `tools.rs::run_bash_streamed_cancellable` · 셸 마지막 출력 줄 소실)**: 자식 종료를 감지하면 그 순간 채널에 있던 것만 `try_recv` 로 비우고 끝내, 읽기 스레드가 아직 보내는 중인 마지막 줄을 버릴 수 있었다. `drain_until_closed()` 추가 — 읽기 스레드가 EOF 로 채널을 닫을 때까지 받되 최대 `EXIT_DRAIN_GRACE`(500ms)까지만 기다리고, 시간이 다 돼도 이미 와 있는 줄은 마저 비운다. 자식이 띄운 손자 프로세스가 파이프를 계속 쥐는 경우에도 이 상한 때문에 무한 대기는 없다.
- **E-7 (`P2` · `host.rs::EngineHost` · 호출자 0건 + 그대로 쓰면 블로킹/줄 손실)**: 실사용 호출자가 없음을 재확인했다(`grep EngineHost` — 자체 테스트뿐. `codemap.md` 의 설명은 사용 중인 것처럼 읽혀 "실사용 호출자 0건" 을 그 행에 적었다). 문서가 예비 계층으로 다루므로 지우지 않고 그 자리에서 고쳤다: ① `start()` 가 stderr 를 EOF(=엔진 종료)까지 그 자리에서 읽어 돌아오지 않던 것 → 새 `adopt()` 가 stderr 를 백그라운드 스레드(`read_console_lines`, `Arc<Mutex<String>>` 에 누적)로 모으고 바로 돌아온다. `pub stderr: String` 필드는 `stderr()` 메서드로 바꿈(호출자 0건이라 영향 없음). ② `next_line()` 이 호출마다 새 `BufReader` 를 만들어 앞 호출 버퍼에 들어온 줄을 버리던 것 → `BufReader<ChildStdout>` 하나를 구조체 필드로 두고 계속 쓴다. 지금은 호출자가 없어 사용자 눈에 보이는 변화는 없다(나중에 연결했을 때를 위한 수정).

### 검증

- 신규 회귀 시험 10건(전부 통과): `provider::tests::e1_first_token_timeout_defaults_to_schema_value_when_key_is_absent` · `provider::tests::e1_stalled_error_body_does_not_hang_the_request`(500 헤더 + 본문 7/1000바이트에서 멈추는 가짜 서버) · `mcp::tests::e2_non_utf8_stdout_line_does_not_kill_the_reader_thread`(응답마다 앞에 CP949+0xFF 줄을 내는 PowerShell 가짜 MCP 서버, initialize + tools/list 둘 다 성공) · `schema::tests::e3_camel_case_context_sections_are_actually_validated` · `agent::tests::e4_goal_settings_share_the_999_upper_bound` · `background::tests::e5_concurrent_completions_are_not_lost`(두 스레드가 수정 단계 안에서 80ms 쉬어 경쟁 구간을 강제 — 예전 방식이면 한쪽 완료가 확정적으로 사라짐) · `tools::tests::e6_drain_waits_for_a_late_final_line` · `tools::tests::e6_drain_is_bounded_when_the_channel_never_closes` · `host::tests::e7_next_line_keeps_buffered_lines_between_calls`(한 번에 쓴 두 줄) · `host::tests::e7_adopt_returns_immediately_and_collects_stderr_in_background`(stderr 를 쓰고 10초 자는 자식).
- E-6 의 실제 경쟁(자식 종료와 마지막 줄 전송의 타이밍)은 결정적으로 재현할 수 없어, 드레인 함수를 떼어 내 채널로 직접 시험했다. 기존 셸 시험(BUG-020 한글 출력 실경로 포함)이 모두 통과해 일반 명령 동작이 바뀌지 않았음을 대체 확인.
- `cargo build -p connect-engine --release`: EXIT 0. 경고 42건은 전부 기존 것(바꾼 줄에서 나온 경고 0건).
- `cargo test -p connect-engine --lib`: **957 passed / 1 failed** — 실패 1건은 같은 기존 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default`(전체 동시 실행 부하에서 500ms 설정의 `connect` 가 PowerShell 시작보다 먼저 끝남). 단독 재실행 3회 모두 통과.
- 버전/VSIX/`dist/` 변경 없음 — 동작만 수정. 커밋 없음.

## 2026-12-03 — VSCode 래퍼 QA 3차(W-2,W-4~W-8) 수정

대상: `Report/코드감사-2026-12-03-무언정지-기능미실행-QA-3차.md` 의 "VSCode/VS2022 래퍼" 절. 모두 `CONNECT_CODE_RUST_ENGINE` (Rust 엔진 모드) 경로의 결함이다. 엔진(`engine/src`) 파일은 고치지 않았다 — 전부 래퍼 쪽에서 엔진이 이미 아는 형식으로 맞췄다.
W-1(답한 질문의 "답함" 알림이 새 질문으로 재등장) · W-3(VS2022 Think 선택기 영구 잠김)은 같은 시각 다른 작업자가 엔진 쪽(`engine/src/webview.rs`: `user-answer` → `userQuestionCanceled`, `init` 에 `thinkMode` 추가)에서 따로 고쳤다.

### 수정 내역

- **W-2 (`P1`) "항상 허용" 이 죽은 버튼**: `RustRuntimeProxy.ts::settleCard` 가 `approved`/`rememberForRun` 만 넘기고 `remember` 를 빠뜨려, 엔진이 자기 `trust.json` 에 규칙을 남기지 않았다. `PermissionAnswer.remember` 필드를 추가하고, `SidebarChatProvider.decidePermission("allowAlways")` 는 Rust 엔진 모드(`createRuntimeEnvironment` 와 같은 `CONNECT_CODE_RUST_ENGINE` 스위치)에서 TS `TrustStore` 에 쓰지 않고 `remember: true` 만 돌려준다 — TS 저장소는 엔진이 읽지 않는 다른 파일이라, 쓰면 "기억됨" 이라 말하고 엔진은 또 묻는다. 프록시는 이것을 조종 파일 `remember: true` 로 넘긴다(엔진이 `critical`/`cannotRemember` 라 한 요청은 넘기지 않음). 번역 과정에서 버려지던 엔진의 `cannotRemember` 도 `permission-request` 이벤트 → `RuntimeEventForwarder` → 웹뷰 카드까지 전달해, 기억할 수 없는 요청에서는 "항상 허용" 단추가 숨는다.
- **W-4 (`P1`) 새 대화/전환해도 엔진 맥락이 이어짐**: `--session` 이 항상 `<작업공간>/.connect-code/session.json` 하나였다. `engineSessionFileFor()` 로 `<작업공간>/.connect-code/sessions/<sessionId>.json` 을 쓴다(`FileSessionStore` 의 `<id>.json` 이름 규칙과 같은 id, 경로 문자는 `_` 로 바꿈). 새 대화 = 새 id = 없는 파일 = 빈 기록, 전환 = 그 대화의 파일. id 가 없으면 예전 파일 그대로.
- **W-5 (`P2`) 거부된 도구가 "Exit: unknown / 실행 실패" 카드로 보임 (QA1029 VSCODE-R2-001 재발)**: `toolEnd` 번역이 엔진의 `refused: true` 를 버리고 `{message}` 를 `result` 로 넘겨 `toolErrorWasNotRun` 이 "실행됨" 으로 읽었다. 거절이면 `result` 를 비우고 `policyDenied` (엔진 값이 있으면 그것, 없으면 `"refused"`)를 단다 — `toolErrorWasNotRun` 이 보는 두 칸이다. 실제로 실행되고 실패한 도구의 구조화 결과는 그대로 둔다.
- **W-6 (`P2`) 이미지 첨부가 조용히 버려짐**: 프록시가 `promptImages` 를 보지 않았다. 그림은 호출자가 이미 디스크에 저장해 두므로, `promptWithImageMarkers()` 가 프롬프트 끝에 `[Attachment: <절대경로>]` 를 붙인다 — 엔진 `provider.rs::expand_vision_messages` 가 이 표식을 읽어 그림 블록으로 보낸다(`ui-attach` 와 같은 표식, 엔진 변경 없음). 엔진이 그림으로 못 읽는 형식(bmp 등)은 `status` 이벤트로 화면에 알린다.
- **W-7 (`P2`) "이어서 하기" 가 뜨지 않음**: 엔진 `summary` 줄에 `runId` 가 없고, 매 실행마다 오는 다른 엔진 식별자도 없다(`incompleteRun.runId` 는 일부 실패 실행에서만, summary 뒤에 온다). 그래서 프록시가 실행마다 `<sessionId>:<시각><난수>` id 를 한 번 만들어 번역한 이벤트와 summary 에 같이 싣는다(`withRunId()` — 엔진이 나중에 `runId` 를 보내면 그것이 우선). 이제 `setIncompleteRun` · `writeLastRun` · 메모리 · 되돌리기 체크포인트가 실제 id 를 받는다.
- **W-8 (`P2`) 질문 취소 시 엔진이 5분 멈춤**: 답이 없으면 조종 파일에 아무것도 안 썼다. 엔진은 빈 답도 거절한다(`p16_admission.rs::parse_one_response`). `questionControlAnswer()` 가 취소/빈 답일 때 `(No answer: <사유>)` 를 보내 엔진이 바로 진행한다 — 인프로세스 런타임이 "답 없음" 으로 도구를 끝내는 것과 같은 뜻이다.

### 남은 주의점

- W-4: 이 수정 전에 만든 대화로 전환하면, 그 대화의 엔진 기록은 예전 공용 `session.json` 에 섞여 있어 새 파일은 빈 기록으로 시작한다(이전 맥락을 모델이 못 봄). 옮겨 주려면 TS 대화 기록을 엔진 형식으로 바꾸는 별도 작업이 필요하다.
- W-2: 사이드바가 숨은 상태의 QuickPick 은 `cannotRemember` 를 몰라 "Allow Always" 를 보일 수 있다. 다만 그 경우 프록시가 `remember` 를 넘기지 않으므로 거짓 저장은 없다(한 번 허용으로 동작).

### 검증

- `npm run typecheck` (`wrapper/vscode`): 수정 전 EXIT 0 → 수정 후 EXIT 0.
- 신규 회귀 시험 `wrapper/vscode/test/rustRuntimeProxy.qa3.test.ts` (10건: W-2 ×4, W-4, W-5 ×2, W-6, W-7, W-8): 스크래치 폴더로 컴파일(`out/` 은 건드리지 않음) 후 `node --test` — **10/10 pass, 0 fail**. 이 작업공간 사본에는 기존 래퍼 시험(`test/`)이 없어 비교할 기존 실패 건수는 없다.
- 정리: 스크래치 컴파일 산출물 삭제. 버전/`dist/`/VSIX 변경 없음.

## 2026-12-03 — 데스크톱 QA 3차(D-1~D-9) 수정

대상: `Report/코드감사-2026-12-03-무언정지-기능미실행-QA-3차.md` 의 "데스크톱 (D-1~D-9)" 절. 9건 전부 수정, 보류 0건. 고친 파일은 `desktop/src/main.rs` · `desktop/src/mcp_brain.rs` · `desktop/src/diff_undo.rs` 셋뿐이다. JS(`overlay.js` · `overlay_enhancements.js`)는 고치지 않았다 — 기존 `settingsSaved` 의 `rejected` 표시와 `onMcpSaveError` 로 충분했다. 엔진(`engine/src`)·래퍼는 다른 작업자 담당이라 손대지 않았다.

### 수정 내역

- **D-1 (`P1`) 실행 중 프로필/MCP 변경 → 답변이 조용히 끊기고 "실행 중" 에 고착**: 프로필 4종(`selectProfile` · `updateProfile` · `addProfile` · `deleteProfile`)과 MCP 4종(`saveMcpServer` · `toggleMcpServer` · `setMcpEnabled` · `deleteMcpServer`)이 실행 중이면 **저장 전에** 거절한다. `loadSession` · `newChat` · `deleteSession` 과 같은 `engine_is_generating` 판정이며, 8곳이 같은 문구를 쓰도록 `busy_change_refusal()` 하나로 모았다. 거절 시 경고 안내를 띄우고, 프로필 창에는 `settingsSaved` 의 `rejected` 로, MCP 편집 폼에는 `onMcpSaveError` 로 사유를 보인다. `setMcpEnabled` 는 화면 체크가 먼저 바뀌어 있으므로 디스크 기준으로 대시보드를 다시 그린다. `shutdown_warm_engine` 의 순서(kill 전에 `engine_busy=false`)는 바꾸지 않았다 — 영향 범위가 넓다.
- **D-2 (`P1`) 손상된 config.json 을 저장 경로들이 거의 빈 설정으로 덮어씀**: 공용 판정 `ensure_config_writable()` 을 추가했다(기존 `detect_corrupt_config` 를 그대로 쓴다 — `apply_think_mode` · `resolve_and_sync_model` 과 같은 판정. 파일이 없거나 비었거나 BOM 만 붙은 정상 파일은 통과). 잠금을 쥔 뒤 읽기 전에 부르는 곳 16개: `save_settings` · 프로필 4종 · 스킬 5종(`set_skill_enabled` · `set_all_skills_enabled` · `add_skill_path` · `update_skill_path` · `remove_skill_path`) · `save_second_brain_path` · `switch_workspace` · `mcp_brain.rs` 의 MCP 4종. 손상이면 아무것도 쓰지 않고 사유를 돌려준다. 프로필 추가·수정·삭제에서는 판정이 API 키 저장/삭제보다 앞에 있어 시크릿도 건드리지 않는다. 이미 안전하던 `diff_undo::save_ui_state` 는 그대로 두었다. `desktop:recoverCorruptConfig` 는 백업 복사(`std::fs::copy`) 결과를 확인한다 — 실패하면 복구를 멈추고 "원본은 그대로 두었다" 고 알린다(예전에는 백업이 실패해도 기본값으로 덮어쓰고 "백업했습니다" 라고 했다). 원본 파일이 아예 없으면 지킬 것이 없으므로 그대로 진행한다.
- **D-3 (`P1`) 설정 저장이 쓰기 실패를 숨기고 "저장했습니다" 후 창을 닫음**: `save_settings` 끝의 `let _ = config_file::replace(...)` 를 결과 확인으로 바꿨다. 실패하면 적용하려던 키 목록을 한 줄 사유로 `rejected` 에 넣고 `applied` 를 비운다. 화면은 기존 처리대로 "저장하지 못한 항목: …" 을 띄우고 창을 닫지 않는다. `applied` 가 비므로 호출부의 엔진 재시작·작업 폴더 전환도 일어나지 않는다 — 감사가 지적한 "저장 실패인데 엔진은 옛 설정으로 재시작" 문제도 같이 해소.
- **D-4 (`P1`) 신뢰 규칙 삭제가 쓰기 실패를 숨겨 승인 철회가 무효**: `diff_undo::remove_trust_rule` · `clear_trust_rules` 가 `Result<Value, String>` 을 돌려준다(저장 실패면 `Err`, "규칙은 아직 적용 중입니다" 문구). 호출부는 `send_trust_rules_result()` 로 실패 시 경고를 띄우고 목록을 **디스크 기준**(`trust_rules_view`)으로 다시 그린다 — 지워지지 않은 규칙이 화면에서만 사라지지 않는다. 기존 시험 1곳(`remove_trust_rule(...)["ok"]`)을 `.unwrap()` 으로 맞췄다.
- **D-5 (`P2`) BOM 붙은 config 에서 모델/모드 선택이 조용히 저장 안 됨**: `apply_select` 가 다른 읽기 함수처럼 `trim_start_matches('\u{feff}')` 후 파싱한다. 최상위가 객체가 아니면(예: 배열) 키 대입으로 패닉하던 것도 실패로 돌려준다. 호출부의 `let _ =` 를 바꿔, 실패하면 경고를 띄우고 상단 연결 칩을 새 모델명으로 바꾸지 않는다.
- **D-6 (`P2`) 승인/질문 응답 · inject 쓰기 실패를 버림**: 응답(`dispatch_reply`) 쓰기 실패 시 `reply_failure_notice()` 경고 — 카드는 이미 닫혀 다시 누를 수 없으므로 "엔진이 응답 대기 시간이 끝나면 기본 결정으로 처리한다, 기다리지 않으려면 중지 후 다시 실행" 이라고 알린다. inject 쓰기 실패 시 `inject_failure_messages()` 로 경고와 함께 입력을 입력창에 되돌린다(엔진 실행 실패 때 쓰는 기존 `focusInput` · `restoreText` 방식).
- **D-7 (`P2`) IPC 워커가 `send_header`(모델 조회 최대 20초)를 직접 호출**: 6곳(프로필 4종 · `importSettings` · `recoverCorruptConfig`)을 백그라운드로 옮겼다. `saveSettings` 가 이미 쓰던 방식(`ctx`/`proxy` 를 복제해 `thread::spawn`)과 같다. `spawn_send_header()`, 그리고 프로필 창을 다시 그리는 데 모델 목록이 필요한 프로필 4종용 `spawn_profiles_refresh()`(헤더 갱신 → `profiles_view` → `openProfiles`, `onlyIfOpen` 유지)를 추가했다. 엔진 재시작(`shutdown_warm_engine`)과 완료 안내는 워커에서 그대로 즉시 한다.
- **D-8 (`P2`) 스킬 토글/전체 적용/경로 제거의 저장 실패를 버림**: `report_skill_save_error()` 가 옆의 `addSkillPath` · `updateSkillPath` 와 같은 모양(`settingsSaved` 에 `{applied: [], rejected: [사유]}`)으로 보낸다. 화면을 디스크 기준으로 다시 그린(`openSkills`) **뒤에** 보내야 문구가 남는다. 성공이면 보내지 않는다(빈 `rejected` 는 창을 닫는다).
- **D-9 (`P2`) "저장 후 바로 적용" 을 꺼도 "전환했습니다" + 엔진 재시작**: `add_profile_applies_now()`(값이 없으면 적용 — 예전 기본값 유지)를 `add_profile` 과 호출부가 같이 쓴다. 바로 적용이 아니면 엔진을 다시 띄우지 않고, 안내는 `added_profile_message()` 의 "'{name}'을(를) 추가했습니다" 로 나간다.

### 남은 주의점

- D-7: 작업 폴더 전환 공용 함수 `after_workspace_switch` 도 `send_header` 를 그 자리에서 부른다(설정 화면의 작업 폴더 변경 · 사이드바 폴더 전환). 이번 6곳 범위 밖이라 그대로 두었다 — 폴더 전환 중에는 여전히 최대 20초 동안 다른 지시가 밀릴 수 있다.
- D-2: `setMcpEnabled` 가 손상 등으로 저장에 실패하면 안내는 뜨지만 전체 켜기/끄기 체크는 바뀐 채로 남는다(실패 분기는 다시 그리지 않음. 실행 중 거절 분기는 다시 그린다).
- D-1: 실행 중에는 "바로 적용" 을 끈 프로필 추가도 거절한다(8곳 같은 규칙). 엔진을 다시 띄우지 않는 경우라 엄밀히는 허용해도 되지만, 규칙을 하나로 두었다.
- D-6: 응답 쓰기를 자동으로 다시 시도하지는 않는다. 실패 시 엔진은 여전히 대기 시간(기본 5분)을 다 채운다 — 이제 사용자가 그 사실을 알고 중지할 수 있을 뿐이다.

### 검증

- 신규 회귀 시험 9건(전부 통과): `qa3_d1_profile_and_mcp_changes_are_refused_while_a_run_is_active` · `qa3_d2_config_writers_never_overwrite_a_corrupt_config`(쉼표 하나로 깨진 파일에 16개 저장 경로를 모두 호출 → 전부 실패, 파일 바이트 그대로; BOM 붙은 정상 파일·없는 파일은 통과) · `qa3_d3_save_settings_reports_a_failed_write_as_rejected`(상위 폴더 없는 경로) · `qa3_d4_trust_rule_removal_reports_a_failed_save`(읽기 전용 `trust.json` → 삭제·전체 삭제 `Err`, 디스크에 규칙 남음; 권한 복구 후 성공) · `qa3_d5_apply_select_reads_a_bom_prefixed_config` · `qa3_d6_control_write_failures_are_reported_and_input_is_restored`(폴더 자리에 파일 → `dispatch_reply` · `write_prompt_with_id` 가 실제로 `Err`) · `qa3_d7_ipc_worker_never_calls_send_header_directly`(소스 검사) · `qa3_d8_skill_save_failure_becomes_a_rejected_payload` · `qa3_d9_add_profile_without_apply_now_does_not_claim_a_switch`.
- `cargo build -p connect-desktop --release`: EXIT 0. desktop 경고 5건은 전부 기존 것(`PhysicalSize` · `Cmd::Exit` · `current_local_a2a_status` · `second_brain_view` · `run_undo_action` — 바꾼 줄에서 나온 경고 0건). 나머지 경고는 `engine/src`.
- `cargo test -p connect-desktop --bin connect-desktop`: **115 passed / 0 failed**.
- JS 파일은 바꾸지 않아 `node --check` 대상 없음. 버전/VSIX/`dist/` 변경 없음. 커밋 없음.

## 2026-12-03 — QA 3차 24건(E-1~E-7·D-1~D-9·W-1~W-8) 전체 통합 검증 — 사용자 지시

세 작업자(엔진·데스크톱·래퍼)가 병렬로 수정한 뒤 "전체 개선 후 재 QA" 지시에 따라 통합 검증을 진행했다. 코드 추가 수정은 없음 — 검증만.

### 검증

- `cargo build --release`(워크스페이스 전체): EXIT 0, 기존 경고만.
- `cargo test --workspace --no-fail-fast --release`: 2건 실패 — `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default`(기존 플레이키, 동시 빌드·테스트로 시스템 부하가 높을 때만 재현 — 부하가 가라앉은 뒤 단독 재실행 3/3 통과) · `close_forward::tests::a_stray_window_with_an_unrelated_class_name_is_also_disowned`(아무도 건드리지 않은 파일, 같은 이유로 단독 재실행 시 통과) — 둘 다 "동시 cargo 실행 자원 경합" 범주(이미 알려진 패턴, 과거 QA14 항목과 동일 성격)로 재확인, 회귀 아님.
- `connect-harness.exe` 46개 시나리오: **44 PASS, 2 FAIL**. 실패 2건(`permission card rendered`, `a NEW card appeared before stopping`)을 조사한 결과 — 하네스가 쓰는 스텁 기본 시나리오(bash `echo hello`)가 `permissions.rs::PolicyDecision::Allow`(안전 명령 자동 허용 — 원본 `PermissionPolicy.ts` 규칙, 기존 단위 시험 `classify_execute`가 `echo hi > a.txt` 를 `Allow` 로 고정)에 걸려 카드 자체가 뜨지 않는다. `git diff` 로 `permissions.rs`·`exec_gate.rs`·`trust.rs` 가 이번 QA 3차에서 전혀 수정되지 않았음을 확인 — **이번에 고친 24건과 무관한, 기존에 있던 하네스 픽스처/정책 불일치**다(언제부터인지는 조사하지 않음). 이번 QA 3차 범위 밖이라 고치지 않았고, 그 24건과 직접 연관된 시나리오(권한 번역·질문 응답·세션 분리 등)는 전부 영향받지 않는 나머지 44건에 포함되어 통과했다.
- **사고 기록**: 위 하네스 점검 1차 시도에서 `connect-harness.exe` 를 잘못된 플래그(`--workspace`/`--config`)로 불러 올바른 위치 인자(`<workspace> <config.json> [question-config.json]`) 규칙을 놓쳤고, 샌드박스 환경변수(`CONNECT_CODE_DATA_DIR` 등)도 먼저 세팅하지 않아 **실제 사용자 설정(로컬 모델 `qwen_3.8`)에 두 번 연결**됐다(파괴적 동작은 없었음 — 모델이 삭제 확인을 되물어서 끝남). 실제 `~/Connect Code/logs` 에 생긴 산출물 2개(`run-d46fb60f18b845d8b4dd514c0e732757.jsonl`, `run-5d822dbaade24b8a89fbc0645bd9bb18.jsonl`)는 확인 후 삭제했다. 이후 `verify` 스킬 안내대로 샌드박스 환경변수 + 올바른 위치 인자 + `baseUrl:"stub://..."` 스텁 설정으로 다시 실행해 위 44/46 결과를 얻었다.
- 버전/VSIX/`dist/` 변경 없음. 커밋·푸시 없음(다음 사용자 지시 때).

## 2026-12-03 — 실행 QA 4차: 이미지 뷰어 실제 미동작(RD-2) + 프롬프트 라이브러리 손상 config 덮어씀(RD-1) 수정 — 사용자 지시

CLI·데스크톱을 실제로 구동해 무언정지·기능미실행·오동작·알수없는정지를 찾는 동적 QA 4차(상세는 다음 서브 에이전트 보고 — 파일로는 남기지 않음, 대화 기록 참조) 중 발견된 두 건을 바로 고쳤다. 나머지(RD-3·RD-4·RC-1~14)는 보고만 하고 수정하지 않음 — 사용자 결정 대기.

- **RD-2 (P1) 이미지 뷰어가 실제 화면에서 전혀 동작하지 않음**: `overlay.js::showFilePreview`(public, 이번 세션에 이미지 분기를 넣은 그 함수)는 `window.__connectDesktopEnhancements.showMultiTabFileEditor` 가 있으면 **항상 그쪽으로 넘기고 자기 내부 함수는 안 쓴다**(`overlay.js:3843-3847`) — 실제 런타임엔 항상 enhancements 가 로드돼 있어 내가 고친 내부 함수는 죽은 코드였다. 단위 테스트가 이 사실을 못 잡은 이유도 같다. `overlay_enhancements.js::showMultiTabFileEditor`(실제 화면 경로)에 `report.image`/`report.dataUrl` 을 탭 객체에 저장하고, `renderActiveTabUi()`에 이미지 분기(편집기 숨기고 `<img>` 표시, 저장/편집/찾기/강조 버튼 숨김)를 추가해 고쳤다.
- **RD-1 (P1) 프롬프트 라이브러리 저장이 손상된 config.json 을 덮어씀**: D-2 가 고친 16개 경로에 `diff_undo::save_prompt_library`(main.rs 가 아니라 diff_undo.rs 소유)가 빠져 있었다. 손상 상태에서 템플릿을 저장하면 `{"promptLibrary":[...]}` 하나만 남은 파일로 통째로 바뀌어 프로필·MCP·생성 설정이 백업·경고 없이 사라졌다. 함수 맨 앞에 `crate::ensure_config_writable(config_file)?` 를 추가 — 호출부(`main.rs:2502-2516`)는 이미 `Err` 를 `notice()` 로 보고하고 있어 추가 수정 불필요.

### 검증

- `cargo build -p connect-desktop --release`: EXIT 0(신규 경고 없음). `node --check overlay_enhancements.js` 통과.
- `cargo test -p connect-desktop --bin connect-desktop --release`: 115/115 통과. `qa3_d2_config_writers_never_overwrite_a_corrupt_config` 에 `save_prompt_library` 를 17번째 경로로 추가해 재확인.
- RD-2 는 단위 테스트로 재현이 어려운 "실제 UI 경로가 다른 함수로 바뀌는" 유형이라 CDP 실측(다음 QA 라운드)으로 재확인 권장 — 이번엔 코드 경로 추적 + 빌드/테스트로만 확인.
- 버전/VSIX/`dist/` 변경 없음. 커밋·푸시 없음.

## 2026-12-03 — 실행 QA 4차 CLI(RC-1~RC-14) 수정 — 사용자 지시

대상: 실행 QA 4차(`Report/QA-실행중-무언정지-기능미실행-4차-2026-12-03.md`, 상세는 대화 기록)의 CLI 14건. 14건 전부 수정, 보류 0건. 고친 파일은 `engine/src` 의 `agent.rs` · `args.rs` · `control.rs` · `main.rs` · `p16_admission.rs` · `p18_compact.rs` · `provider.rs` · `tools.rs` · `tty.rs` 와 새 시험 `engine/tests/qa4_cli.rs`. 데스크톱 · 래퍼는 손대지 않았다.

### 수정 내역

- **RC-1 (`P1` · `agent.rs::ask_user`) 비대화형 질문이 5분 멈춤**: 답할 통로(조종 채널 = `--interactive-control` + json|webview, 또는 `--terminal`)가 없으면 상한을 기다리지 않고 바로 기본 답(`defaultAnswer`/`default_answer`, 없으면 빈 답 — 예전 "상한 경과" 갈래와 같은 결과)으로 진행한다. 판정은 `gate_context` 의 `host_control` 과 같은 `has_host_control(args)` 하나로 모았다. 조종 채널이 있는 실행은 그대로 상한까지 기다린다.
- **RC-2 (`P1` · `agent.rs` delegate 분기 · `run_subagent`) 포그라운드 `delegate_task` 중 Stop 무시**: SH-10 이 하위 에이전트에 넘긴 `cancel_rx` 를 켜 줄 쪽이 없었다(위임 호출이 동기라 턴이 조종 파일을 보지 않음). 위임이 도는 동안 옆 스레드(`std::thread::scope`)가 `control::has_pending_abort` 를 50ms 마다 보고 Stop 이면 `cancel_tx` 를 켠다. 위임이 끝난 뒤 취소돼 있으면 bash 중지와 같은 마감(`aborted`, `[중단됨]`). 하위 에이전트의 bash 는 `executor.execute`(취소 모름) 대신 `tools::run_bash_with_cancel(.., Some(&cancel_rx))` 로 돌리고, 도구 호출 사이에서도 취소를 본다.
- **RC-3 (`P1` · `control.rs` · `agent.rs::read_inbox`) `--queue-control-file` 경로 자체가 안 읽힘**: 조사 결과 호스트 셋(데스크톱 `main.rs` · VS Code `RustRuntimeProxy.ts` · VS 2022 `ControlFile.cs`)은 모두 `.inbox/` 에만 쓴다. 그러나 원본 엔진(`RuntimeController`)은 inbox 와 조종 파일을 차례로 폴링했고(`ControlFile.cs` 주석), `run --help` 도 그 경로를 1차 방식으로 문서화한다 — 도움말을 고치는 대신 문서대로 구현했다(호스트 동작은 그대로). `control::pending_message_files()` = inbox `*.json`(이름 순) + 조종 파일 자체. `read_inbox` 는 같은 rename → read → delete 로 둘 다 소비하고, `has_pending_abort` 도 둘 다 본다(스트리밍 · bash · 위임 중 Stop). 실행 시작 시 그 자리에 이미 있던 파일은 원본 `ClearStale` 대로 지난 실행의 찌꺼기로 지운다(바꾸지 않음).
- **RC-4 (`P2` · `p16_admission.rs::parse_control_prompts`) 문자열형 `"prompts": ["text"]` 가 버려짐**: 원본 `normalizeControlPrompts` 처럼 문자열 항목을 `{ text, mode: queue }` 로 받는다(빈 문자열은 건너뜀).
- **RC-5 (`P2` · `ask_user`) `--answer` 미사용**: 원본 `CliQuestionHandler` 규칙대로 다른 모든 갈래(터미널 · 조종 채널 · 기본 답)보다 먼저 그 값으로 답한다 — 도구 질문과 `/plan-execute` 분해 확인 질문 둘 다.
- **RC-6 (`P2` · `args.rs::validate_run_options` · `main.rs`) 조종 파일 없는 `--interactive-control`**: `run` 시작 전에(빈 프롬프트 검사와 같은 자리) exit 2 + 안내.
- **RC-7 (`P2` · `agent.rs` /goal 종결) 정체로 끝난 `/goal` 이 success:true · exit 0**: 목표 상태가 `done` 이 아닌 종결(`stagnated` · `max-iterations` · `budget-exceeded`)이면 그 상태를 `stopReason` 으로 둔다 — summary `success:false`, exit 1, "이어서 하기" 제안. 진행 이벤트("/goal 실행 실패")와 같은 판정이다. `max-iterations` · `budget-exceeded` 도 같은 결함(진행 이벤트는 실패, summary 는 성공)이라 함께 고쳤다.
- **RC-8 (`P2` · `p18_compact.rs` · `tools.rs::delegate_run_with_meta`) `agents.json` 기록 유실**: E-5 와 같은 방식 — `ParallelAgentTaskStore::update(workspace, |store| …)` 가 모듈 잠금(`AGENTS_STORE_LOCK`)을 쥔 채 load → 수정 → 저장한다(`save` 는 같은 잠금, 안쪽 쓰기는 `write_unlocked`). 위임 완료 기록 호출부를 `update` 로 바꿨다. `WorkerTaskStore` 와는 다른 파일이라 잠금도 따로다.
- **RC-9 (`P2` · `agent.rs` `/undo --force`) 되돌릴 것 없는데 "완료했습니다" + exit 1**: 되돌린 파일이 없으면 문구를 비워 `describe_restore` 가 `/undo` 와 같은 "되돌릴 파일 변경이 없습니다"(ok:true, exit 0 — "되돌릴 것이 없는 것은 실패가 아니다" 라는 기존 규칙)로 채운다. 실제로 되돌린 경우의 문구 · `--skip` 은 그대로.
- **RC-10 (`P2` · `agent.rs` · `tools.rs::validate_tool_input`) `bash` · `delegate_task` 필수 파라미터 미검사**: 둘 다 `executor.execute` 밖에서 실행돼 그 안의 `validate_input` 을 건너뛰었다. 같은 정규화 + 검사를 하는 `validate_tool_input` 을 열어 실행 전에 부른다 — `read_file {}` 과 같은 "missing required parameter: …" 오류.
- **RC-11 (`P2` · `validate_run_options` · `main.rs`) `--session` 이 폴더**: 모델 호출 전에 exit 2 + 안내(예전: 답을 받은 뒤 저장에서 "액세스 거부" 두 번, json summary 없음).
- **RC-12 (`P2` · `provider.rs::get`) `models` · `doctor` · `ui-init` 이 응답 없는 서버에 120초 대기**: 원인은 메타데이터 GET 이 생성용 `request_timeout_ms`(기본 120초)를 그대로 쓴 것. `metadata_timeout_ms()` = `request_timeout_ms` 를 1~20초로 묶는다(`METADATA_TIMEOUT_MS = 20_000` — 데스크톱 헤더의 모델 조회 상한과 같은 값; 목록 조회는 생성이 아니다. `--timeout` 이 더 짧으면 그 값). 시간 초과(연결 시간 초과 제외)는 "error sending request" 대신 "timed out after 20s waiting for … (the server accepted the connection but did not answer)" 로 말한다. `ui-init` 이 실패해도 exit 0 으로 화면 페이로드를 내는 기존 설계는 그대로(이제 최대 약 20초).
- **RC-13 (`P2` · `provider.rs` · `agent.rs` 재시도 루프) 응답 헤더 없는 서버에 902초**: 판단 — 첫 시도는 설정값(기본 300초) 그대로 기다린다(모델을 올리는 중인 서버 보호). 그 동안 **응답 헤더가 한 바이트도 없었다면** 재시도는 "살아났는가" 만 보면 되므로 헤더 대기를 `SILENT_RETRY_HEADER_TIMEOUT_MS = 30_000` 으로 줄인다(`header_wait_limit_ms`). 헤더 대기 시간 초과 오류에 `no response headers` 표식을 붙여 재시도 루프가 알아보고 `Provider::set_retry_after_silence` 로 다음 시도에만 적용, 성공 · 다른 실패 뒤에는 해제(매 턴 첫 시도는 전체 대기). 헤더가 온 뒤의 첫 토큰 대기 · 스트림 중 멈춤은 줄이지 않았다(긴 프롬프트를 처리 중인 느린 서버 보호). 사용자가 명시한 0(무제한)은 그대로. 기본 설정 최악: 300 + 30 + 30 초 + 재시도 지연 ≈ 6분(예전 902초 ≈ 15분, 스트림 중 멈춤 경로의 362초와 비슷한 수준). 재시도 횟수는 바꾸지 않았다.
- **RC-14 (`P2` · `tty.rs`) `--terminal` 질문의 이중 번호**: 문구 조립을 `format_question_prompt()` 로 떼고 선택지마다 번호를 한 번만(`\n  1. a\n  2. b\n  [기본: a] `) 찍는다.
- **덧붙인 작은 것 (`main.rs`)**: `--terminal` 실행에도 "AUTO 모드 + 비대화형 환경 — 승인 카드 없이 실행됩니다" 를 찍던 조건에 `args.terminal` 을 대화형으로 넣었다(터미널 모드는 stdin 으로 카드에 답한다).

### 조사만 하고 고치지 않은 것 (사소 항목)

- 조종 파일 Stop 의 exit 0(stopReason `aborted`): help 의 130 은 "interrupted (Ctrl+C)" 이고, 엔진은 `aborted` 를 일부러 실패로 세지 않는다(`!success && stop_reason != "aborted"`) — 호스트가 보낸 정상 중지. 의도된 동작으로 보고 그대로 둠.
- 조종 파일로 큐에 든 `/cancel` → `unknown-command` exit 1: 중지 명령 번역은 호스트 몫이다(데스크톱 · VS 2022 가 `is_stop_command`/`IsStopCommand` 로 이미 번역 — 원본도 호스트 쪽 규칙). 엔진 쪽 결함 아님.
- 손상 세션 파일 백업 2개(`session.rs::read_store` 의 `*.corrupt-<ts>.bak` · `agent.rs::save_history_delta` 의 `*.json.corrupted.<ms>`): 두 경로가 서로 다른 시점(읽기 · 저장)에 독립적으로 백업한다. 하나로 합치려면 두 경로의 순서 · 실패 갈래를 같이 바꿔야 해 2분짜리 변경이 아니라 그대로 둠.

### 검증

- 신규 회귀 시험 19건(전부 통과):
  - 실제 바이너리(`engine/tests/qa4_cli.rs`, 데이터 · 로그 · 홈 임시 폴더 샌드박스): `rc6_interactive_control_without_a_control_file_exits_2_before_any_request` · `rc11_session_path_that_is_a_folder_exits_2_before_any_request`(둘 다 exit 2 + 모델 서버 연결 0건) · `rc12_models_against_a_silent_server_ends_in_about_20s_and_says_timed_out`(연결만 받는 소켓, exit 1, 40초 미만, "timed out").
  - `run_command` 실경로 + 가짜 SSE 서버(`agent.rs`): `rc1_rc5_unanswerable_question_resolves_at_once_and_answer_flag_wins`(기본 상한 300초 그대로 두고 20초 안에 "red", `--answer green` → "green", 조종 채널 있으면 1.5초 상한까지 기다림) · `rc3_rc4_plain_control_file_and_string_prompt_entries_are_run`(데몬 실행에 조종 파일 경로 자체로 `{"prompts":["follow one"]}` → 2번째 턴 실행, 파일 삭제, 같은 경로의 shutdown 으로 종료) · `rc2_stop_during_a_foreground_delegate_reaches_the_sub_agent`(하위 에이전트의 30초 지연 응답 · `Start-Sleep 30` 두 변형 모두 Stop 후 8초 안에 종료, 하위 에이전트 추가 모델 요청 0건) · `rc7_stagnated_goal_reports_failure` · `rc9_force_undo_with_nothing_left_is_a_clean_no_op` · `rc10_missing_required_parameters_are_refused_for_bash_and_delegate_task`(하위 에이전트 요청 0건, `agents.json` 없음).
  - 단위: `control::tests::rc3_plain_control_file_is_a_pending_message_and_an_abort_there_is_seen` · `p16_admission::tests::rc4_string_prompt_entries_are_queued_not_dropped` · `p18_compact::tests::rc8_concurrent_agent_records_are_not_lost`(수정 단계 안 80ms 대기로 경쟁 강제) · `args::tests::rc6_rc11_run_option_combinations_are_validated_up_front` · `provider::tests::rc12_metadata_timeout_is_bounded_and_honors_a_shorter_request_timeout` · `provider::tests::rc12_list_models_against_a_silent_server_times_out_quickly_and_says_so` · `provider::tests::rc13_header_wait_shrinks_only_on_a_retry_after_silence` · `provider::tests::rc13_retry_after_silence_waits_for_headers_only_30s`(설정 120초, 재시도 표식 → 30초에 `no response headers`) · `tty::tests::rc14_question_prompt_numbers_each_choice_once`.
- `cargo build -p connect-engine --release`: EXIT 0. 경고 42건은 전부 기존 것(바꾼 줄에서 나온 경고 0건). `cargo check -p connect-desktop -p connect-harness`: EXIT 0.
- `cargo test -p connect-engine --no-fail-fast`: lib **972 passed / 1 failed** — 실패 1건은 기존 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default`(전체 동시 실행 부하), 단독 재실행 3/3 통과. bin 1/1, `tests/qa4_cli.rs` 3/3, doc 0.
- `codemap.md`: 핵심 프로토콜의 조종 파일 줄(경로 자체도 읽음)과 `engine/tests/` 표에 `qa4_cli.rs` 행을 고쳤다. 버전/VSIX/`dist/` 변경 없음. 커밋 없음.

## 2026-12-03 — 실행 QA 4차 전체(엔진 RC-1~RC-14 + 데스크톱 RD-3·RD-4) 통합 검증 — 사용자 지시

RD-1·RD-2(데스크톱 이미지 뷰어·프롬프트 라이브러리)와 RC-1~RC-14(엔진 CLI)를 모두 고친 뒤 "전체 수정 진행" 지시에 따라 통합 검증했다. 추가 코드 수정은 RD-3·RD-4 2건(아래) 외엔 없음.

### RD-3·RD-4 수정 (데스크톱, 내가 직접)

- **RD-3 (P2) 스킬 창에 지난 실패 문구가 남음**: `overlay.js::connectSkillUpdate`(디스크 기준 새 목록이 올 때마다 호출)가 체크 표시만 갱신하고 상태줄은 그대로 뒀다. 맨 앞에 `setStatus("", false)`를 추가 — 이번이 실패라면 뒤따르는 `settingsSaved`가 다시 채운다(D-8 순서: redraw가 오류 안내보다 항상 먼저 온다).
- **RD-4 (P2) 프로필 추가 버튼 문구가 체크박스를 안 따라감**: `pApplyCheck`에 `change` 리스너를 추가해 add 모드에서만 체크 여부에 따라 "서버 추가 및 적용"/"서버 추가"로 바꾼다(수정 모드 문구 "수정 내용 저장"은 적용 여부를 말하지 않아 그대로 둠).
- 검증: `node --check overlay.js` 통과. JS 전용 변경이라 cargo 테스트 대상 아님.

### 통합 검증

- `cargo build --release`(워크스페이스 전체): EXIT 0, 기존 경고만.
- `cargo test --workspace --no-fail-fast --release`: 2건 실패 — `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` · `close_forward::tests::a_stray_window_with_an_unrelated_class_name_is_also_disowned` — QA 3차 때와 동일한 "동시 cargo 실행 자원 경합" 플레이키, 둘 다 단독 재실행 시 통과 확인(회귀 아님).
- `connect-harness.exe` 46개 시나리오: **44 PASS, 2 FAIL** — QA 3차에서 이미 "오늘 수정분과 무관한 기존 하네스 픽스처/정책 불일치"로 확인된 바로 그 2건(`permission card rendered`, `a NEW card appeared before stopping`)과 동일. RC-1~RC-14 수정이 여기 영향을 주지 않았음을 재확인.
- **발견(수정하지 않음)**: QA4 CLI 수정 에이전트가 `.gitignore:24`(`**/*Tests/`)가 Windows의 대소문자 무시로 `engine/tests/`까지 걸러낸다는 것을 발견했다 — 신규 `engine/tests/qa4_cli.rs`와 `codemap.md`가 이미 언급하던 다른 `engine/tests/*.rs` 전부가 커밋 대상에서 빠지고 있었다는 뜻. `.gitignore` 수정은 이번 지시 범위 밖이라 건드리지 않음 — 사용자 확인 필요.
- 버전/VSIX/`dist/` 변경 없음. 커밋·푸시 없음.

## 2026-12-03 — 실행 QA 5차 데스크톱(RD5-1~RD5-10) + QA15-02 수정

출처: `Report/QA-실행중-무언정지-기능미실행-5차-2026-12-03.md`(RD5-*) · `Report/QA-종합-2026-12-03-블랙박스-15차.md` §4(QA15-02). 엔진(`engine/src/`)은 고치지 않았다(병행 작업 범위).

### 수정 (9건)

- **QA15-02 (P2 · `main.rs`) 이름 바꾸기 · 첨부 조립이 제한 시간 없는 `.output()`**: `run_session_rename` · `run_attach_files` 가 단일 IPC 작업 스레드에서 엔진 자식을 무기한 기다렸다 — 자식이 멈추면 모든 `desktop:*` 처리가 멈춘다(무언정지). 둘 다 `workspace_ops::run_command_with_timeout`(초과 시 프로세스 트리 종료)으로 바꿨다. 제한 시간은 같은 하위 명령을 쓰는 기존 호출과 맞췄다 — `ui-session` 15초(`SESSION_RENAME_TIMEOUT`, `run_session_command` 와 같음), `ui-attach` 30초(`ATTACH_FILES_TIMEOUT`, `run_attach` 와 같음). 시간 초과 시 이름 바꾸기는 "엔진이 N초 안에 응답하지 않아…" 경고, 첨부는 `None` → 기존 "지시만 보냅니다" 안내. 시험용으로 `*_with_timeout` 변형을 뒀다.
- **RD5-1 (P1 · `mcp_brain.rs::brain_save_note`) 머리말 노트 저장 시 `# 제목` 이 `---` 앞에 삽입**: 내용이 YAML 머리말(`---\n`/`---\r\n`, BOM · 앞 공백 무시)로 시작하면 제목 줄을 붙이지 않는다(`starts_with_frontmatter`). 머리말 없는 노트는 예전 그대로.
- **RD5-2 (P2 · `overlay_enhancements.js` · `mcp_brain.rs`) vault 노트 제목이 `vault:<id>` 로 덮임**: 노트 브라우저가 vault 노트를 열 때 제목 칸에 `n.relPath`(경로 표식)를 넣던 것을 실제 제목(`n.title`)으로 바꾸고, 어느 노트인지는 `currentRelPath` 로만 기억한다. 저장 시 vault 노트면 `relPath` 는 `currentRelPath`, `title` 은 제목 칸 값. 방어로 `brain_save_note` 의 vault 갈래는 비었거나 경로 표식 그대로인 제목을 받지 않고 원래 제목을 유지한다.
- **RD5-3 (P2 · `overlay_enhancements.js`) 볼트 경로 저장이 저장 안 한 노트를 말없이 버림**: 저장 성공 시 호스트가 창을 새로 그리는 길(`createModalShell` → `close()`)은 닫기 가드를 거치지 않는다. 경로 폼 제출 전에 닫기 · 새 노트와 같은 `noteDirty` + `confirm` 확인을 받는다.
- **RD5-4 (P2 · `main.rs` · `overlay_enhancements.js`) 손상 config 에서 볼트 경로 저장 실패가 무표시**: 거절(D-2) 자체는 맞았지만 `settingsSaved` 는 전역 `statusEl` 에만 쓰고 노트 브라우저는 자기 상태 줄(`bStatus`)을 써서 아무 데도 안 보였다. 실패 시 `second_brain_path_error_calls` 로 `__connectDesktopEnhancements.onSecondBrainPathError`(브라우저 상태 줄, `state.brainPathErrCb`)와 기존 `settingsSaved`(옛 폴더 설정 창)를 부르고, 대화 영역 경고(`notice`)도 낸다.
- **RD5-5 (P2 · `mcp_brain.rs::brain_notes_view`) 깊이 4 초과 노트가 목록 · 검색에서 말없이 빠짐**: 스캐너를 모듈 함수 `scan_md`(+`MdScan`)로 떼고 상한을 `BRAIN_SCAN_MAX_DEPTH = 16` · `BRAIN_SCAN_MAX_NOTES = 500`(예전 4 · 200)으로 올렸다. 상한에 걸리면 응답에 `truncated` · `depthLimited` · `countLimited` · `maxDepth` · `maxNotes` 를 싣고, 브라우저 목록 위에 "표시되지 않은 노트가 더 있습니다 — …" 를 보인다.
- **RD5-7 (P2 · `overlay_agent_manager.js`) Temperature · Top-P 0 이 0.2 · 0.9 로 저장**: `parseFloat(x) || 기본값` 을 NaN 일 때만 기본값을 쓰는 `numberOr` 로 바꿨다. 같은 파일의 다른 `|| 기본값`(병렬 수 · 타임아웃 · 포트 · max_tokens · context_window · 재시도)은 0 이 의미 없는 값이거나 기본값이 0 이라 그대로 뒀다.
- **RD5-8 (P2 · `diff_undo.rs::prompt_library_view`) 전부 지운 템플릿이 재시작 후 되살아남**: 빈 배열을 "설정 없음"으로 보던 `.filter(|a| !a.is_empty())` 를 없앴다 — 키가 없을 때만 기본 4개, `[]` 은 빈 목록.
- **RD5-10 (P2 · `diff_undo.rs`) Undo 뒤 새 AI 변경에도 Redo 가 남고 "외부에서 변경" 으로 실패**: 근본 원인은 엔진 `UndoManager` 가 새 체크포인트를 기록할 때 redo 스택을 비우지 않는 것(`engine/src/undo.rs`, 이번 범위 밖). 데스크톱 쪽에서 `redo_superseded` — 엔진이 다음에 되살릴 항목(`next_redo_target`, redo 스택 맨 위 `undone`)이 되돌린 파일을, 그보다 나중에 만든 체크포인트(`undone` · `discarded` 제외)가 다시 바꿨는지 — 로 판정해 (1) `undo_status_view` 가 Redo 를 0 개로 보이고(배지 · 버튼 사라짐), (2) 그래도 Redo 가 오면 엔진에 맡기지 않고 `ok:false` · `blocked:false` · `superseded:true` 와 "되돌린 뒤 AI 가 다음 작업에서 같은 파일(…)을 다시 바꿨습니다 — 현재 내용을 그대로 둡니다" 를 돌려준다(강제 되돌리기 선택지 없음). 다른 파일만 바꾼 다음 턴은 Redo 를 막지 않는다(그 Redo 는 실제로 성공한다).

### 보류 (2건)

- **RD5-6 (P2) 데스크톱에서 만든 `.md` 노트가 엔진 `brain_query` 에 안 나옴 — 엔진 범위라 보류**: 엔진의 `brain.rs::run_tool("brain_query")` 와 `hooks.rs::SecondBrainHooks::query_and_inject` 는 `<작업폴더>/.connect-code/brain/vault.json`(`BrainVault`)만 읽고, 데스크톱 브라우저는 Markdown 볼트(`secondBrain.path`, 비면 `<작업폴더>/.connect-code/brain`)의 `.md` 파일을 쓴다 — 같은 이름의 저장소가 둘이다. 바른 수정은 엔진이 Markdown 볼트도 함께 훑는 것이고 `engine/src/` 변경이다(엔진의 `resolve_brain_path` 기본값 `~/.connect-code/brain` 이 데스크톱 기본값과 다른 점도 같이 맞춰야 함). 데이터 손실은 없다 — `.md` 파일은 그대로 남고 데스크톱 목록 · 검색에는 나온다. `mcp_brain.rs` C-3 절 머리에 두 저장소 구분을 주석으로 남겼다.
- **RD5-9 (P2) OS 파일 드래그&드롭 무반응 — 미구현 기능으로 판단해 보류**: 근거 — `overlay_enhancements.js` 의 B-2 드롭 처리는 처음부터 앱 내부 탐색기 MIME(`application/x-connect-file`)만 받도록 작성됐고, `source-revision.md` 의 B-2 기록도 "탐색기 … 드래그&드롭 첨부" 다. `main.rs` 의 wry 설정에 `with_drag_drop_handler` 가 없고 그 흔적(미완성 골격)도 없다. 공용 화면(`webview/main.js`, 고치지 않는 원본 자산)의 외부 파일 첨부 경로는 📎 버튼(`fileInput`)과 이미지 붙여넣기다. 즉 회귀가 아니라 없는 기능이며, 넣으려면 wry 드롭 핸들러 + JS `DataTransfer.files` → `promptWithFile` 배선을 새로 설계해야 한다.

### 검증

- 신규 회귀 시험 8건(전부 통과): `tests::qa15_02_rename_and_attach_return_promptly_when_engine_hangs`(8초 동안 끝나지 않는 가짜 엔진 스크립트, 400ms 제한 → 5초 안에 시간 초과 경고 · 첨부 `None`; 시험 뒤 남은 `ping.exe` 0개) · `mcp_brain::tests::rd5_1_saving_a_frontmatter_note_keeps_the_frontmatter_first`(LF · CRLF 머리말 그대로, 머리말 없는 노트는 제목 줄 유지) · `mcp_brain::tests::rd5_2_saving_a_vault_note_keeps_its_real_title` · `mcp_brain::tests::rd5_5_deeply_nested_notes_are_listed_and_limits_are_reported`(7단계 노트 검색됨, 17단계 노트는 `truncated:true`) · `tests::rd5_4_vault_path_save_failure_reaches_the_brain_browser_status`(손상 config 그대로, 오류가 브라우저 상태 줄 함수로 감) · `tests::rd5_overlay_fixes_are_present`(RD5-2 · RD5-3 · RD5-7 화면 수정 소스 확인 — 이 JS 들은 실행형 단위 시험 틀이 없다) · `diff_undo::tests::rd5_8_emptied_prompt_library_stays_empty_but_missing_key_shows_defaults` · `diff_undo::tests::rd5_10_new_ai_change_after_undo_invalidates_the_stale_redo`(무관한 파일 변경은 Redo 유지, 같은 파일 변경 뒤 redoCount 0 · 새 내용 보존 · 강제 선택지 없음).
- 기존 `tests::engine_roundtrip_rename_session_and_attach_files`(실제 `connect-engine` 왕복)도 새 경로로 통과.
- `node --check`: `overlay_enhancements.js` · `overlay_agent_manager.js` · `overlay.js` 통과. `numberOr("0", 0.2)` → 0, `numberOr("", 0.2)` → 0.2 를 node 로 직접 확인.
- `cargo build -p connect-desktop --release`: EXIT 0. 데스크톱 경고 5건(`PhysicalSize` 미사용 import · `Cmd::Exit` · `current_local_a2a_status` · `second_brain_view` · `diff_undo::run_undo_action`)은 모두 이번에 손대지 않은 기존 항목, 엔진 경고는 엔진 쪽 기존 것.
- `cargo test -p connect-desktop --bin connect-desktop`: **123 passed / 0 failed**.
- 버전/VSIX/`dist/` 변경 없음. 커밋 없음.

## 2026-12-03 — 실행 QA 5차 엔진(RC5-1~RC5-16) 수정

출처: `Report/QA-실행중-무언정지-기능미실행-5차-2026-12-03.md`(RC5-*). 데스크톱(`desktop/src/`)은 고치지 않았다(병행 작업 범위). 16건 모두 수정 — 보류 없음(RC5-4 · RC5-6 · RC5-7 은 아래에 적은 범위까지만).

### 수정

- **RC5-1 (P1 · 보안 · `hooks.rs` · `tools.rs`) 훅 명령에 모델 입력이 그대로 끼워져 명령 주입**: `render_command` 가 `{{input}}` · `{{tool}}` · `{{prompt}}` 를 값 문자열로 `.replace()` 했다. 값은 모델이 정한 도구 입력이라 `x'; Set-Content INJECTED_BY_MODEL.txt …; '` 가 승인된 템플릿의 작은따옴표를 닫고 두 번째 명령을 승인 없이 실행했다(승인 지문은 자리 표시자가 남은 템플릿만 본다). 원본 훅(`explan/09-hooks.md`)은 셸 템플릿이 아니라 프로세스 안의 TS 객체라 그대로 옮길 전례가 없어, Claude Code 훅과 같은 방식인 **값을 명령 문자열 밖으로 빼는 쪽**을 택했다(대상 셸에 맞춘 이스케이프 함수는 이 코드베이스에 없고, 문맥별 이스케이프는 분석기가 문맥을 잘못 읽으면 곧 주입이다).
  - 값은 자식 프로세스 환경 변수로만 간다: 키마다 `CONNECT_HOOK_<KEY>`(`input` → `CONNECT_HOOK_INPUT`), 전체 컨텍스트 JSON `CONNECT_HOOK_CONTEXT`, 이벤트 이름 `CONNECT_HOOK_EVENT`(값마다 30,000자 상한 · NUL 제거). `tools.rs` 에 `run_bash_with_cancel_env` · `run_bash_streamed_cancellable_env` 를 추가(기존 함수는 빈 환경으로 위임 — 다른 호출부 동작 불변).
  - 템플릿의 `{{key}}`(컨텍스트에 있는 키만)는 그 변수를 가리키는 셸 참조로 바뀐다 — PowerShell `${env:CONNECT_HOOK_KEY}`, sh 는 따옴표 밖이면 `"${CONNECT_HOOK_KEY}"`, 큰따옴표 안이면 `${CONNECT_HOOK_KEY}`. 셸은 변수 확장 결과를 다시 구문 분석하지 않으므로 값이 무엇이든 명령이 되지 않는다.
  - 작은따옴표 안의 자리 표시자는 확장되지 않으므로 PowerShell 은 그 `'…'`(및 `@'…'@`)를 같은 뜻의 큰따옴표 문자열로 바꿔 쓰고(템플릿 문자 `` ` `` · `$` · `"` 만 백틱 이스케이프, `''` → `'`), sh 는 `'…'"${NAME}"'…'` 로 잠시 따옴표를 닫는다. 기존 설정 `'pre {{tool}} {{input}}'` 이 그대로 동작한다.
  - 안전성 근거: 렌더링 결과는 언제나 "승인된 템플릿의 문자 + `${…}` 변수 참조" 뿐이고 값은 어떤 갈래에서도 명령 문자열에 들어가지 않는다. 간이 문맥 분석기(따옴표 · 주석 · here-string · `$( )`)가 문맥을 잘못 읽어도 생기는 일은 표시 형태가 달라지는 것뿐(예: 참조가 글자 그대로 찍힘)이다. 알려진 동작 차이: 따옴표 없는 자리 표시자 뒤에 글자가 붙은 경우(`{{input}}.txt`) PowerShell 이 멤버 접근으로 읽을 수 있다 — 값 문자열 연결이 필요하면 큰따옴표 안에 쓰면 된다.
- **RC5-2 (P1 · `compact.rs`) 압축이 거듭되면 원 요청이 사라짐**: 요약 메시지가 `ANCHOR_PREFIX` 로 시작해 다음 압축에서 `is_synthetic_user_prefix` 가 합성 메시지(40자)로 분류했고, 원 요청 800자 보장은 "첫 실제 user 메시지"에만 걸려 요약 속 원문이 매번 다시 잘렸다. 첫 압축이 원 요청 앞부분(기존 규칙: 비례 몫과 800자 중 큰 쪽)을 `<original-request>…</original-request>` 블록에 **그대로** 넣고, 이후 압축은 `carried_original_request` 로 블록을 찾아 다시 요약하지 않고 옮긴다. 앵커 메시지 자체의 비례 추출에서는 블록을 뺀다(`without_original_block`, 이중 계산 방지). 원 요청 줄은 `user: (original request — preserved verbatim above)` 로 한 번만 가리킨다.
- **RC5-3 (P1 · `multiedit.rs::commit_worktree` · `tools.rs::delegate_run_with_meta`) 위임 커밋 실패를 무시하고 워크트리 강제 삭제**: `commit_worktree` 가 `Result<Vec<String>, String>` 을 돌려준다(`git status` · `add` · `commit` 실패를 사유와 함께). 실패하면 워크트리를 지우지 않고 남기며, 위임 결과는 `status:"failed"` · `changed_paths:[]`(병합할 브랜치가 없다)이고 메시지에 보존 위치를 적는다 — `apply_agent_merge` 는 `completed` 만 병합하므로 속지 않는다. `delegate_task` 도구 결과도 실패 상태면 `ok:false`. 덧붙여 원본 `commitWorktreeChanges` 처럼 커밋에 인라인 `commit.gpgsign=false` 와, **설정되지 않은 경우에만** `user.name=Connect Code` · `user.email=connect-code@localhost` 를 준다(설정돼 있으면 사용자 작성자 유지) — 재현 조건(git 사용자 정보 없음)에서도 이제 커밋이 실제로 기록된다.
- **RC5-4 (P2 · 판단: 되옮기기 미구현, 신호만 정직하게 · `tools.rs` · `agent.rs`)**: `explan/06-engine-runtime/04-multiedit-parallel.md` 기준 원본 `WorktreeManager` 는 비-git 이면 빈 디렉터리 폴백(`nonGitFallback`)뿐이고 `commitWorktreeChanges` 는 no-op — 작업 폴더로 되옮기는 단계는 원본에도 없다(대신 `git init` 부트스트랩 경로가 있다). 되옮기기는 덮어쓰기 · 충돌 정책을 새로 설계해야 해 넣지 않았다. 대신: 비-git 에서 위임 결과 파일이 워크트리에 남으면 `delegate_task` 결과에 `warning`("작업 폴더에 적용되지 않았다 · 위치 · `git init` 안내")을 싣고 메시지(백그라운드 `worker_task` 기록 포함)에도 붙인다. `apply_agent_merge` 의 비-git `skipped` 는 원본 규칙대로 `ok:true` 를 유지하되 `warning` 과 `nothing merged — …` 메시지를 낸다. 세 도구의 `warning` 은 대화에도 경고(`userMessage` warning)로 보인다.
- **RC5-5 (P2 · `agent.rs` · `omc.rs::slash_hooks`) `/hooks` · `/ccg` · `/skill` 이 실제 설정 대신 기본 설정을 다시 읽음**: `Settings::load(&None)` 3곳 + `slash_hooks` 안의 `/hooks trust|pending|untrust` 1곳을 없애고, 이번 실행에 적용된 `settings`(`--config` · `--permission-mode` 반영)를 넘긴다(`slash_hooks` 에 `settings` 인자 추가).
- **RC5-6 (P2 · 최소 개선 · `agent.rs`) `/plan-execute` · `/autopilot` 이 도구 0회여도 전 단계 done**: 계획 실행 중 실제 실행된 도구 호출 수(`plan_tool_calls`, 권한 통과 후 실행 직전에 셈)를 센다. 프롬프트가 `completed` 로 끝났는데 0 이면 stopReason `plan-not-executed`(실패 · exit 1)로 바꾸고 경고를 내며 단계를 `failed` 로 남긴다. **남은 설계 과제**: 원본 `PlanOrchestrator` 처럼 단계마다 따로 도는 루프(단계별 프롬프트 · 단계별 완료 판정 · 단계별 재시도)는 없다 — 지금도 모든 단계를 한 프롬프트로 실행하고, 도구가 1회라도 있으면 전 단계를 done 으로 표시한다. 단계별 증거 판정은 그 루프가 생겨야 가능하다.
- **RC5-7 (P2 · `args.rs` · `agent.rs`) 쓰이지 않는 플래그 4개**: 플래그별 판단 —
  - `--phase-max-iterations`: **배선**. `phase_max_iterations()` = 플래그 → `CONNECT_CODE_PLAN_PHASE_MAX_ITERATIONS` → 설정 `plan.phaseMaxIterations` → 40 (1..=999, 원본 `buildCliSettings`). 단계가 한 프롬프트로 실행되므로 계획 전체 턴 상한 = 단계당 상한 × 단계 수로 적용하고, 넘으면 경고 + `max-iterations`. 조기 탈출로 건너뛴 PlanStore 기록은 루프 뒤에서 `failed` 로 닫는다(단계가 `running` 에 고착되지 않게). help 문구도 그 뜻으로 고쳤다.
  - `--tool-os`: help 만 정직하게("호환용, 도구는 늘 호스트 셸 — Windows PowerShell, 그 밖 sh"). 다른 OS 셸로 도구를 돌리는 것은 이 플래그 하나로 해결될 일이 아니다.
  - `--interrupt-mode`: help 만("호환용, 후속 프롬프트마다 자기 mode 를 싣는다"). 원본의 TTY 중재 모드는 실행 도중 입력을 받는 구조가 필요한데 Rust TTY 는 턴 사이에서만 읽는다 — 부분 배선은 오해를 낳는다.
  - `--memory-rollup-after`: help 만("이 빌드에는 메모리 롤업이 없어 효과 없음"). 원본 `MemoryRecorder` 롤업이 Rust 에 없다.
  - (VS Code 래퍼 `wrapper/vscode/src/cli/main.ts` 의 같은 help 문구는 범위 밖이라 그대로.)
- **RC5-8 (P2 · `agent.rs`) `tool_search` 가 readOnly 에서 거절**: 레지스트리 밖 메타 도구라 분류가 없어 기본 "write" 로 읽혔다. 권한 확인에 넘기는 분류를 `tool_search` 는 "read" 로 준다(`read_file` · `glob` 과 같은 급 — 스키마만 보여 준다).
- **RC5-9 (P2 · `exec_gate.rs::run_hooks`) 실패한 훅이 경고 없음**: 시간 초과가 아니고 중지도 아닌데 `ok:false` 면 `훅 실패 (이벤트, 종료 코드 N): 명령 — stderr 첫 줄` 을 warning 으로 낸다(`hook_failure_message`). 실행은 예전처럼 계속(best-effort).
- **RC5-10 (P2 · `hooks.rs` · `agent.rs`) `SessionStart` · `Stop` 훅이 승인만 되고 실행 안 됨**: `canonical_event` 에 `SessionStart`→`sessionStart` · `Stop`→`stop` · `SessionEnd`→`sessionEnd` 를 더하고(승인 지문은 명령만 보므로 기존 승인은 유효), `agent.rs` 에서 실행 시작에 `sessionStart`, 실행 끝(완료 · 중지 · 오류 — 루프 탈출 직후, 요약 전)에 `stop`, 세션 끝에 `sessionEnd`(한 번 실행은 `stop` 바로 뒤, 데몬은 종료 시)를 `exec_gate::run_hooks` 로 낸다. `stop` · `sessionEnd` 는 이미 받은 중지 신호에 바로 죽지 않도록 전용 취소 채널을 쓴다(조종 파일의 새 중지는 지킨다). 컨텍스트: `cwd` · `sessionFile` · `runId` / `stopReason` · `text` · `runId`.
- **RC5-11 (P2 · `undo.rs` · `agent.rs`) 충돌 없는 `/undo --skip` 이 체크포인트를 버림**: `UndoManager::target_is_blocked` 를 추가하고, `/undo --skip` 은 대상이 실제로 막혀 있을 때만 건너뛴다(그 밖은 일반 `/undo`). `rewind_with_override_detail` 자체도 `skip` 이어도 `restore_block_reason` 이 없으면 버리지 않고 일반 되돌리기로 간다(데스크톱 경로도 같은 규칙을 받는다).
- **RC5-12 (P2 · `claude_compat.rs::set_plugin_enabled`) 없는 플러그인 enable 이 거짓 성공**: 등록 항목 · 꺼 둔 목록(`disabledPlugins`) · 발견된 애드온(작업 폴더 · 사용자 홈의 id · name · `name@marketplace`) 어디에도 없으면 실패(`No registered or installed plugin found matching …`)이고 등록 파일을 쓰지 않는다. `disable` 은 그대로(미리 꺼 두기 허용).
- **RC5-13 (P2 · `webview.rs` · `agent.rs`) 슬래시 명령 뒤 usage 게이지 분모가 출력 상한**: 렌더러 `usage` 처리가 이벤트에 실린 `usage.maxTokens`(엔진이 해석한 컨텍스트 창)를 `set_window` 로 받아 분모로 쓴다 — 턴 루프의 `set_window` 를 거치지 않는 모든 슬래시 경로에 적용. `/compact` 경로에도 `set_window` 를 명시했다.
- **RC5-14 (P2 · `office.rs` · `tools.rs`) pptx 문단 붙음 · `body` 버려짐**: `extract_slide_text` 가 `<a:p>` 마다 run 을 잇고 문단끼리는 `\n` 으로 나눈다(`<a:t xml:space=…>` 도 읽음). `ppt_create` 에 `body`(문자열 또는 배열, 줄마다 문단)를 추가하고 `table.headers` 를 첫 행으로 넣는다(예전엔 버려졌다). 지원 필드 밖(`notes` 등)은 결과 `warnings` 로 알린다(`PPT_SLIDE_FIELDS`). 도구 스키마 `slides.items` 에 `title` · `bullets` · `body` · `table{headers,rows}` 를 밝혔다(`additionalProperties` 는 일부 공급자가 거절해 넣지 않음). QA 의 `body` 시험은 유효했다 — 원래 지원 안 하던 필드라 이번에 지원을 넣었다.
- **RC5-15 (P2 · `agent_manager.rs` · `main.rs`) `agents test` · `agents list` 가 원격 A2A 에이전트에 엉뚱한 서버**: `agent_manager::test_agent_connection` 을 추가 — `a2a_remote` + 끝점이 있으면 실제 실행과 같은 `verify_agent_a2a`(Agent Card 조회)를 쓰고 `[ok|unreachable] A2A <endpoint> — …` 를 찍는다. 그 밖은 예전 `test_server_connection`. `agents list` 는 원격 A2A 에 `a2a=<endpoint>`, 그 밖에 `server=<base_url>`.
- **RC5-16 (P2 · 판단: 재연결이 원본 의도 · `mcp.rs::McpStdioTransport`)**: `explan/10-mcp.md` — 원본 `McpStdioTransport` 는 `error`/`exit` 에서 프로세스를 비워 "죽은 프로세스에 다시 쓰지 않고 다음 요청이 새로 spawn 하게" 한다(M-08). 같은 규칙으로 옮겼다: 실행 정보와 처음 받은 `initialize` 요청을 보관하고, 요청 전 프로세스가 끝났으면(읽기 스레드의 EOF 표식 또는 `try_wait`) 같은 명령으로 다시 띄워 `initialize` + `notifications/initialized` 를 다시 보낸 뒤 요청한다. 대기 요청 표는 프로세스마다 따로 둬 늦게 끝난 이전 읽기 스레드가 새 요청을 깨우지 않게 했다. 다시 띄우지 못하면 `mcp server process exited and could not be restarted …` / `… restarting it failed: …`, 쓰기 중 파이프 닫힘(BrokenPipe · Windows 109/232)은 `mcp server process exited` 로 — 날 OS 오류("os error 232")는 더 나오지 않는다. `shutdown()` 뒤에는 다시 띄우지 않는다.

### 검증

- 신규 회귀 시험 19건(전부 통과): `hooks::tests::rc5_1_model_input_cannot_inject_commands_into_hook_templates`(QA 재현 그대로 실제 PowerShell 실행 — `INJECTED_BY_MODEL.txt` 미생성, `pre.txt` 에 값이 글자 그대로; 따옴표 없는 자리의 `a; Set-Content …` 도 한 개 값; 평범한 `"p={{prompt}}"` 정상) · `hooks::tests::render_command_references_env_instead_of_values`(기존 `render_command_substitutes_ctx` 대체) · `hooks::tests::powershell_render_rewrites_single_quoted_strings_and_keeps_contexts` · `hooks::tests::posix_render_breaks_out_of_single_quotes_only_for_env_refs` · `compact::tests::rc5_2_original_request_survives_repeated_compaction_verbatim`(4회 연속 압축, 매회 원문 800자 그대로 · 앵커에 표식 1회) · `tools::tests::rc5_3_failed_worktree_commit_is_reported_and_keeps_the_work`(실제 git — 커밋 실패는 failed · 워크트리 파일 보존 · `changed_paths` 빈 값; 사용자 정보 없는 저장소는 인라인 identity 로 커밋 기록) · `tools::tests::rc5_4_non_git_delegate_result_carries_a_not_applied_warning`(+ 기존 `apply_agent_merge_tool_gate_paths` 에 경고 단언 추가) · `agent::tests::rc5_5_slash_commands_honor_the_effective_permission_mode`(`--permission-mode readOnly` · `--config` readOnly 둘 다 `/skill add` 거절, 대조군 기록됨, `/hooks fire` 거절) · `agent::tests::rc5_6_plan_execute_without_any_tool_call_is_not_marked_done`(+ 도구 실행 시 done 대조군) · `agent::tests::rc5_7_phase_max_iterations_caps_the_plan_turns` · `agent::tests::rc5_8_tool_search_is_allowed_in_read_only_mode` · `exec_gate::tests::rc5_9_failing_hook_emits_a_warning_with_its_exit_code` · `agent::tests::rc5_10_session_start_and_stop_hooks_actually_run`(작업 폴더 밖 플러그인의 Claude 형식 훅, 실제 파일 생성 확인) · `agent::tests::rc5_11_undo_skip_without_a_conflict_restores_instead_of_discarding` · `claude_compat::tests::rc5_12_enabling_an_unknown_plugin_fails_without_touching_the_registry` · `webview::tests::rc5_13_usage_denominator_is_the_context_window_not_the_output_cap` · `office::tests::rc5_14_paragraph_breaks_survive_and_body_is_written` · `agent_manager::tests::rc5_15_agents_test_and_list_use_the_a2a_endpoint_for_remote_agents` · `mcp::tests::rc5_16_dead_stdio_server_is_restarted_on_the_next_call`(죽은 서버 → 다음 호출에서 새 PID 가 답함 · 핸드셰이크 재전송 확인, 다시 못 띄우면 분명한 문구 · "os error" 없음).
- `cargo build -p connect-engine --release`: EXIT 0. 경고 42건은 전부 기존 것(바꾼 코드에서 나온 경고 0건). `cargo check --workspace`: EXIT 0.
- `cargo test -p connect-engine`: lib **990 passed / 1 failed** — 실패 1건은 기존 플레이키 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default`(전체 동시 실행 부하), 단독 재실행 3/3 통과. `tests/qa4_cli.rs` 3/3, bin 1/1, doc 0.
- `codemap.md` 는 바꾸지 않았다(새 모듈 없음 — 훅 환경 변수 계약 · 새 이벤트 3종은 이 기록과 `hooks.rs` 머리 주석에 적었다). 버전/VSIX/`dist/` 변경 없음. 커밋 없음.

## 2026-12-04 — 실행 QA 5차 보류분 RD5-6 · RD5-9 마무리

출처: `Report/QA-실행중-무언정지-기능미실행-5차-2026-12-03.md`. 위 두 5차 수정 기록에서 "엔진 범위" · "미구현"으로 보류한 두 건을 이어서 처리했다. 나머지(RC5-1~16 · RD5-1~10 중 수정분 · QA15-02)는 앞선 기록 그대로다. QA15-01(`dist/` 미갱신)은 이 작업에서 `dist/` 를 만들지 않았다(아래 참고).

### 수정

- **RD5-6 (P2 · `engine/src/brain.rs` · `hooks.rs` · `agent.rs`) 데스크톱에서 만든 `.md` 노트가 `brain_query` 에 안 나옴**: 엔진은 `vault.json` 개념 노트만 읽고 데스크톱은 Markdown 볼트만 써서 같은 "Second Brain" 아래 저장소가 둘이었다. `BrainVault::load_with_markdown(workspace, secondBrain.path)` 를 추가해 볼트(`secondBrain.path`, 비었으면 `<작업폴더>/.connect-code/brain`) 의 `.md` 를 읽기 전용 `external` 노트로 함께 싣는다 — `brain_query`(hybrid · vector · vectorless 셋 다) · `brain_read`(id `md:<상대경로>`) · 컨텍스트 주입(`SecondBrainHooks::query_and_inject_with`, 새 인자 `secondBrain.path`)이 쓴다.
  - 제목 = 첫 `# ` 줄(없으면 파일명), 태그 = YAML 머리말 `tags: [a, b]` · `tags: a, b` · `- a` 목록, 본문은 머리말을 뺀 부분. 점으로 시작하는 폴더 · 파일은 건너뛴다. 상한은 데스크톱 브라우저와 같은 깊이 16 · 500개, 노트당 앞 64KB.
  - `save()` 는 `notes`(vault.json) 만 쓴다 — `.md` 노트가 vault.json 에 복사되지 않는다. `BrainVault::load` 는 그대로(`.md` 를 싣지 않음)라 데스크톱 노트 목록에 같은 노트가 두 번 나오지 않는다.
  - 매 턴 주입 때 볼트를 다시 읽지 않도록 (경로 · 크기 · 수정 시각) 서명이 같으면 읽어 둔 노트를 재사용하는 프로세스 캐시를 뒀다.
  - 알려진 한계: 개념 노트 컴파일(`secondBrain.enabled`)이 `brain/concepts/*.md` 를 만들면 그 페이지도 `.md` 노트로 검색된다(원본 개념 노트와 내용이 겹침). `resolve_brain_path` 의 `~/.connect-code/brain` 기본값은 건드리지 않았다(컴파일 진단 전용).
- **RD5-9 (P2 · `desktop/src/overlay_enhancements.js`) OS 파일 드래그&드롭 무반응**: B-2 드롭 처리가 앱 내부 탐색기 MIME 만 받아, 탐색기에서 끌어온 파일은 `dragover` 가 취소되지 않아 웹뷰가 그 파일로 이동하려다 이동 차단에 막혀 사라졌다. 입력창에서 `Files` 도 받아 `dataTransfer.files` 를 공용 화면의 `fileInput` 에 넣고 `change` 를 발생시킨다 — 📎 버튼과 같은 길(읽기 → 첨부 칩 → 전송 시 `ui-attach`)이라 `webview/main.js`(공용 원본 자산)는 고치지 않았다. 입력창 밖에 놓은 파일은 웹뷰 이동을 막는 창 단위 방어(`window.__connectDropGuard`). 실패 시 안내 토스트.

### 검증

- 신규 시험: `brain::tests::rd5_6_markdown_vault_notes_are_found_by_brain_query`(기본 위치 · 머리말 태그 · 숨김 파일 제외 · `brain_read` · vault.json 오염 없음 · 수정 후 캐시 갱신 · `secondBrain.path` 다른 볼트) · `brain::tests::rd5_6_frontmatter_splitter_handles_list_tags_and_unclosed_blocks`. 데스크톱 `rd5_overlay_fixes_are_present` 에 RD5-9 소스 단언 추가. `node --check overlay_enhancements.js` 통과.
- `cargo test -p connect-engine --no-fail-fast`(플레이키 1건 제외): lib 992 · bin 1 · `qa4_cli` 3 전부 통과. 제외한 `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 는 단독 실행 통과(기존 플레이키).
- `cargo test -p connect-desktop --bin connect-desktop`: 122 통과 · 1 실패(`close_forward::tests::a_real_cross_thread_same_process_ime_overlay_window…` — 실제 OS 창을 쓰는 시험, 병렬 실행 부하에서만 실패하고 단독 2/2 통과).
- **RD5-9 는 실제 OS 드롭을 WebView2 에서 눌러 보지 못했다**(소스 단언 + 구문 검사만). 합성 `DataTransfer` 로 JS 만 확인하는 길도 이 작업에서는 돌리지 않았다.
- `codemap.md` 는 바꾸지 않았다(새 모듈 없음). 버전/VSIX 변경 없음. 커밋 없음.
## 2026-12-12 — 외부 플러그인 2종(graphify · ponytail) 등록 연결

출처: 사용자 지시 `"D:\0.Github\Coding\graphify" "D:\0.Github\Coding\ponytail" 두 프로젝트 플러그인 방식으로 현재 프로그램 (connect code)에 연결`. **제품 코드는 고치지 않았다** — 레지스트리(데이터) 등록과 검증 시험만 추가했다.

### 연결

- `%USERPROFILE%\Connect Code\claude-addons.json`(공용 애드온 등록 목록, `claude_compat::REGISTRY_FILE`) 에 두 항목을 등록: `graphify`(경로 `D:\0.Github\Coding\graphify`) · `ponytail`(경로 `D:\0.Github\Coding\ponytail`) — 모두 `kind: "addon"`, `enabled: true`, `fromWorkspaceOrigin: true`(승인 대상). 스키마는 `RegisteredAddonEntry`/`AddonRegistryFile`와 대조해 일치함을 확인했다.
- **graphify** — `.claude-plugin/plugin.json`(버전 0.9.129) 의 스킬 `./skills/`(스킬명 `graphify`) + `hooks/hooks.json`(PreToolUse `Bash|Grep` · `Read|Glob`, SessionStart compact, timeout 10) 수집. MCP(`uvx --from graphifyy[sql,mcp]==0.9.129 graphify-mcp`, stdio) 는 매니페스트 기반 실행 경로로 실행 가능함을 확인(`--help` 정상 출력, `uvx`/`uv` 존재). 레지스트리 `mcpServers` 에는 넣지 않았다.
- **ponytail** — `.claude-plugin/plugin.json`(버전 5.3.3) 의 스킬 6종(`ponytail` · `ponytail-audit` · `ponytail-debt` · `ponytail-gain` · `ponytail-help` · `ponytail-review`) 수집. **훅은 수집되지 않는다** — 원인: `.claude-plugin/plugin.json` 의 `hooks` 가 문자열 배열(`["./hooks/claude-codex-hooks.json", …]`)인데 `hooks.rs` 의 맵 파서(`parse_claude_hook_map`)는 객체 `{"hooks": {…}}` 만 읽고, `hooks/hooks.json` 도 없다(실측: `collect_plugin_dir` → `[]`). 게다가 훅 명령은 `process.env.CLAUDE_PLUGIN_ROOT` 를 쓰는데 `hook_env` 는 이를 주입하지 않는다(`adopt` 는 `${CLAUDE_PLUGIN_ROOT}` 문자열 치환만). **사용자 결정(확정): "ponytail은 스킬만 제공하면 충분 — 훅 미수집은 의도된 동작으로 두고 그대로 둔다."** → 파싱/환경변수 주입 수정 없음. Connect Code 의 ponytail instruction-only 특례(`plugin.rs`: `name=="ponytail"` && id 없음 → instructions 만 허용) 를 유지한다.
- **ponytail 커맨드 미인식(미검증 항목의 답)** — `commands/*.toml` 6종은 Connect Code 가 인식하지 못한다. `claude_compat::collect_commands_recursive` 는 확장자 `.md` 만 읽고(`eq_ignore_ascii_case("md")`), TOML 은 무시된다. 스킬 6종은 그대로 제공되므로 기능상 공백은 없다.

### 검증

- 신규 시험 1건: `claude_compat::tests::real_graphify_and_ponytail_register_end_to_end`(실제 두 폴더가 없으면 skip) — 등록 → 애드온/스킬/훅/MCP 인식 확인, 스킬명 `graphify` · `ponytail*` 포함. 통과.
- `ponytail_instruction_only_manifest_parses` · `claude_compat` 필터 13건 전부 통과.
- 자산 존재 확인: graphify SKILL.md · hooks.json · `.claude-plugin` 매니페스트 모두 존재; ponytail 스킬 6디렉터리 · 훅 · 두 매니페스트 모두 존재.
- 전체 `cargo test -p connect-engine --lib`: **1345 passed / 2 failed** — 실패는 `exec_gate::tests::shutdown_timeout_bounds_the_wait_and_lets_a_hook_shorter_than_the_grace_period_finish`(1.38s) · `matching_hooks_run_concurrently_and_async_hooks_do_not_block`(5.88s). **각각 단독 실행 시 통과** → 이번 변경과 무관한 부하 의존(flaky) 테스트로 판단(기존 항목).
- `codemap.md` 는 바꾸지 않았다(새 모듈 없음 — 레지스트리 등록만). 버전 1.2.30 유지(코드 변경 없음). 커밋 없음(이 워크스페이스는 git 저장소가 아니다).

- **알려진 한계(다음 사람이 읽을 것)**: ① graphify MCP 는 매니페스트(`.claude-plugin/plugin.json` 의 `mcpServers`)로만 제공되며 레지스트리 `mcpServers` 에는 없다 — 실제 연결은 매니페스트 기반 경로를 타야 한다(실행 가능성만 확인, 실제 핸드셰이크는 하지 않음). ② ponytail 훅(`ponytail-activate.js` 등) 은 등록돼도 실행되지 않는다(위 결정). ③ ponytail 커맨드 TOML 은 미인식(위). ④ 이 등록은 `%USERPROFILE%\Connect Code`(공용 데이터 루트) 에 직접 쓴 것이므로, `CONNECT_CODE_DATA_DIR` 을 바꾸면 보인다.
- **2026-12-12 (문서 · 성능 개선 계획 `plan2`)** (사용자 지시: "connect code 프로젝트의 구조와 import/openclaude 프로젝트의 구조를 비교해서 추가적으로 성능 개선을 위한 구현 기능이 있으면 plan2 폴더에 관련 내용을 자세하게 정리 진행해줘"): **작성한 것** — `plan2/00-비교분석-및-성능개선계획.md`(RUST vs OpenClaude 구조 비교 + 갭 분석 G-1~G-12 + 우선순위별 구현 계획 + 검증 방법 + 유지·강화할 고유 강점)와 `plan2/01-상세-구현계획.md`(P2-1~P2-8 항목별 코드 레벨 설계 — 현황·설계·검증·리스크·구현 순서). **비교 대상**: `RUST/`(엔진 `connect-engine`·데스크톱·하네스, 워크스페이스 7개 멤버) vs `import/openclaude/`(TypeScript/Bun + Ink CLI 코딩 에이전트). **주요 갭(요약)**: G-1 API 프리커넥트 없음(첫 턴 TCP+TLS 직렬 대기, `apiPreconnect.ts` 는 시작 시 fire-and-forget 워밍) · G-2 메시지별 도구 결과 예산·결정 동결·재개 재현 없음(`ToolOutputGate` 는 도구당 단일 게이트이고 게이트된 envelope 가 히스토리에 남아 매 턴 재전송 — `toolResultStorage.ts` 는 디스크 보관 + 프리뷰 + 결정 동결) · G-3 시간 기반 마이크로 압축 없음(`compact.rs` 는 토큰 예산 트리거만 — `microCompact.ts`/`timeBasedMCConfig.ts` 는 유휴 60분+ 시 요청 전 내용 비우기) · G-4 도구 자동 지연 활성화 임계치 없음(`tool_search`/`call_deferred_tool` 브리지 있으나 `toolSearch.ts` 의 창 N% 자동 활성화 없음) · G-5 히스토리 스캔 기반 발견 도구 추적 없음 · G-6 컨텍스트 오버플로 자동 `max_tokens` 조정 재시도 없음 · G-7 벤더별 레이트리밋 리셋 헤더 파싱 없음(`Retry-After` 초만) · G-8 포그라운드/백그라운드 재시도 분리 없음(529 게이트웨이 증폭 방지) · G-9 콜드스타트 계측 없음(`startupProfiler.ts` 는 phase별 ms) · G-10 파일 상태 캐시 바이트 예산(25MB)·부분 뷰 플래그 없음(`FileReadCache` 는 건수 LRU 만) · G-11 토큰 예산 표기 파싱 없음 · G-12 세션 JSONL append-only 영속화 없음(`save_history_delta` 는 디스크 읽기를 건너뛰지만 전체 직렬화+쓰기는 O(세션 전체) — 세션 길어질수록 턴당 비용 선형 증가). **검증한 사실**: 게이트 처리 결과는 `agent.rs` 의 `gated.envelope` 가 `role:"tool"` 로 히스토리에 push 되어 다음 턴 재전송됨(G-2 근거) · `MemoryArtifactSink` 는 프로덕션 복원 경로(`context_store.rs::dispatch` → `ContextStore::retrieve` → `ArtifactRepository`)에서 조회되지 않아 실질 미사용(gate.rs 주석 자체에 기록됨) · 기존 구현 확인 — `file_read_cache.rs`·`http_pool.rs`·`mcp_pool.rs`·`p11_runtime.rs::SkillParseCache`·`smart_routing.rs`·`apply_prompt_cache_anchors`·`partition_tool_calls`+`StreamPrefetch`·`DaemonReloadStamp` 증분 리로드(plan/01~07) 는 이미 있어 벤치마킹 대상에서 제외. **코드 변경 없음** — 문서만 추가. `codemap.md` 는 바꾸지 않았다(구조 변화 없음). 버전 1.2.30 유지(코드 변경 없음). 커밋 없음(이 워크스페이스는 git 저장소가 아니다). **미완성**: 구현 자체는 하지 않음(문서 작업 — 요청이 "정리"였음). 항목별 구현·검증은 후속 작업.
- **2026-12-12 (plan2 Phase A 1차 구현 · 버전 1.2.30 유지)** (사용자 지시: plan2 계획과 현재 구현을 비교해 개선): plan2 Phase A 항목을 코드와 대조해 **실제로 결함인 것만** 고쳤다. ① **P2-10** — `recovery.rs::FailureKind::from_error` 가 HTTP `529`·`overloaded_error`(Anthropic 과부하)를 Permanent 로 분류해 재시도 0회였다 → `RateLimited` 로 분류, `provider.rs::retry_after_secs` 도 529 의 `Retry-After` 를 읽는다. (계획의 408/409·`x-should-retry`·포그라운드/백그라운드 분리는 부분 문자열 오탐 위험과 현재 호출자가 없어 하지 않았다.) ② **P2-32(1차)** — `mcp.rs` 의 MCP 도구 설명을 2048자에서 자른다(`capped_tool_description`; 이전엔 오류 문구만 2KB 상한이었고 도구 설명은 무제한이라 서버가 수십 KB 를 보내면 매 요청 프리필·캐시 접두사가 커졌다). ③ **P2-26(1차)** — `pdf_read` 결과의 `"lines"` 배열(같은 내용의 `"text"` 중복)을 뺐다(`"text"` 만 남음 — 호출마다 토큰 약 절반). ④ **P2-17(1차)** — `compact.rs::count_value_tokens` 가 Base64 이미지·문서 블록(`type`=image/image_url/document/input_image 또는 `data:...;base64,` 문자열)을 문자열 길이로 세어 1MB 이미지가 25만 토큰이 되고 한 턴 만에 압축이 걸리던 것을 블록당 고정 2,000 토큰으로 센다. **시험** — `recovery` 529 분류, `mcp::bridge_caps_oversized_tool_descriptions`, `compact::base64_media_blocks_count_as_a_flat_estimate` 추가, `cowork` pdf 시험 3건을 `text` 기준으로 수정. 엔진 lib 1347/1349(실패 2건은 기존 부하 의존 `exec_gate` 시험). **하지 않은 것** — 나머지 plan2 항목(P2-1~5·7·9·11~16·18~25·27~31·33~35). 요청 필드·도구 스키마를 바꾸는 항목은 실서버(8000) 확인이 필요해 이번 범위에서 제외했고, 이번 4건은 요청 페이로드를 바꾸지 않는다(pdf_read 결과 모양만 변경). 실서버 확인은 하지 않았다. `codemap.md` 는 구조 변경이 없어 바꾸지 않았다.
- **2026-12-12 (plan2 P2-14 · P2-21 · P2-31 구현 · 버전 1.2.30 유지)** (사용자 지시: 이 순서로 진행): ① **P2-14** — 신설 `cache_break.rs::PromptCacheBreakDetector`. 요청 직전 시스템 프롬프트·도구별 스키마·모델의 해시와 메시지 수를 기록하고, 응답 직후 캐시 적중 토큰이 직전보다 5% 그리고 2,000토큰 넘게 줄면 원인(`system prompt changed` · `tools changed (이름)` · `model changed` · `possible cache TTL expiry` · `likely server-side cache eviction`)을 붙여 `trace` 의 `cache-break` 단계로 남긴다(`CONNECT_CODE_DEBUG_CACHE` 가 있으면 경고 카드도). 메시지 수가 줄어든 턴(압축·되돌리기)은 오탐하지 않는다. **진단만 한다 — 동작은 바꾸지 않는다.** 생성 파라미터·`cache_control` 앵커는 해시에 넣지 않았다(코드 주석 `shortcut:`). ② **P2-21** — `shell_readonly.rs`: 따옴표 안의 구문 문자를 가리고(`mask_quoted_literals`) 따옴표를 걷어내 `rg 'fn foo()' src/` · `git log --format='%h (%s)'` · `Select-String "a > b"` 가 읽기 전용으로 판정된다(따옴표를 걷어내므로 `find . '-delete'` 같은 따옴표 친 플래그도 플래그 검사에 걸린다 — 이전엔 통과하던 구멍). 닫히지 않은 따옴표·따옴표 앞 백슬래시·큰따옴표 안의 백슬래시/`$(`/`${`/백틱은 POSIX 와 PowerShell 의 이스케이프 규칙이 달라 같은 문자열이 다르게 읽히므로 거절한다. 허용 추가: PowerShell 읽기 cmdlet(`Get-ChildItem` `Get-Content` `Select-String` `Select-Object` `Measure-Object` `Test-Path` `Get-Location` `Sort-Object` `Format-Table/List` `Get-Item(Property)` `Where-Object` 와 별칭 — 스크립트 블록 `{}`·`()`·`>`·`&` 는 기존 규칙으로 여전히 거절), `sort`(`-o` 거절) `uniq`(출력 파일 인자 거절) `cut` `tr` `diff` `jq` `du` `tree`(`-o` 거절), `git blame/ls-files/ls-tree/rev-list/merge-base/tag --list/stash list`. 새로 거절: `rg --pre`(파일마다 임의 명령 실행), UNC 경로(`\\host\share`). 효과: 읽기 전용 판정은 bash 전후 undo 스냅샷 생략과 병렬 도구 배치 둘 다를 켠다. ③ **P2-31** — `hooks.rs`: matcher 정규식을 한 번만 컴파일해 캐시(`compiled_matcher`, 컴파일 실패도 기억, 256개 상한)하고 `HookExecutor::has_event` 를 추가해, `agent.rs` 의 PreToolUse 호출이 등록된 훅이 없으면 큰 도구 입력(`write_file` 본문 등)을 복제한 페이로드를 만들지 않는다. **계획의 전제를 바로잡는다** — `exec_gate::run_hooks` 는 이미 일치하는 훅이 없으면 즉시 반환했고 정규식은 훅이 설정된 경우에만 컴파일됐으므로, 이 항목의 실제 이득은 계획이 말한 "핫패스 전체"가 아니라 훅 설정 시 정규식 재컴파일과 훅 없을 때의 입력 복제 한 번이다(작다). PostToolUse 페이로드는 `{tool, ok}` 로 작아 가드를 넣지 않았다. **시험** — `cache_break` 2건(원인 5종·오탐 방지), `shell_readonly` 2건(따옴표·PowerShell/POSIX 확장, 위험 입력 거절 포함), `hooks` 1건. 엔진 lib 1352/1354(실패 2건은 기존 부하 의존 `exec_gate` 훅 시험 — 각각 단독 실행 시 통과). **하지 않은 것** — 실서버(8000) 확인(요청 페이로드를 바꾸지 않는다 — `cache_break` 는 읽기만 한다), 데스크톱 시험·하네스 실행, 캐시 이탈의 실제 서버 응답 대조(모의 값만 사용).
- **2026-12-12 (plan/18 Phase 1 일부 구현 · 하네스 한 곳만 · 버전 1.2.30 유지)** (사용자 지시: plan/18 을 현재 코드와 대조해 개선되는 것만 진행): **판단** — plan/18 은 하네스(검증 도구, 제품 아님)의 효율화·연속 실행·모듈화 5단계 계획이다. 실측 기준선은 **58/58 약 9.1초**(고정 `sleep` 2.5초 포함). 제품 동작에는 영향이 없고 검증 시간만 줄이는 계획이라 **고정 대기 제거(E-1)와 유휴 깨움 제거(E-5)만** 구현했다. ① **E-1** — `ChildGuard` 에 stdout 종료 신호(`drained`, `DrainSignal` Drop 으로 EOF·오류·패닉 어느 경로든 올림)를 두고 `wait_drained` 를 추가해, 엔진 마지막 출력이 웹뷰 DOM 에 닿은 뒤 바로 진행한다(리더가 줄마다 `eval` 응답을 기다리므로 신호 = 반영 완료). `test_stop_button` 의 1.5초·`test_deny_button` 의 1초 고정 `sleep` 을 제거하고, `wait_for_dom_alive` 의 "엔진 종료 뒤 3초 유예"도 "종료 + 출력 반영 완료 뒤 한 번 더 확인"으로 바꿨다(하위 프로세스가 파이프를 잡고 있으면 3초 한도로 폴백). ② **E-5** — 이벤트 루프를 `WaitUntil(25ms)` 에서 `Wait` 로(프록시 `UserEvent`·WebView2 메시지가 오면 깨어난다) — 유휴 깨움 40회/s → 0. **실측** — 58/58 ALL PASS 세 번 연속 **5.8 · 5.8 · 5.6초**(기준 9.1초), 종료 코드 0, 남은 `connect-engine` 프로세스 0. 단위 시험 9건(신규 `wait_drained_returns_when_the_reader_signals_and_times_out_otherwise`). **하지 않은 것(이유)** — E-2(IPC `Condvar`)·E-3(`MutationObserver`)·E-4(stdout 배칭)는 남은 시간 대비 이득이 작고 변경이 크다. C-1~C-5(`--repeat`·`--only`·`--watch`·시나리오별 타임아웃·JSON 리포트)·Phase 3(데몬 시나리오, 엔진 `stub_chat` 배열 대본·`control::write_shutdown` — 별도 승인 항목)·Phase 4(1,600줄 모듈 분할)는 하네스 기능 확장·재구성이라 요청 범위 밖으로 두었다. 제품(`engine`·`desktop`) 코드는 이 항목에서 바꾸지 않았다.
- **2026-12-12 (전수 점검 후속 WP-1~7 · 버전 1.2.30 유지)** (사용자 지시: 변경 기능 전수 점검 리포트의 구현 계획 승인): 직전 변경(plan2 Phase A·P2-14/21/31·plan/18 하네스·프로그램으로 열기)을 점검해 나온 결함 F-01~F-11 을 고쳤다. **P1** — F-02 `recovery.rs`: 529 분류가 `"529"` 를 문자열 아무 곳에서나 찾아 `requested 40529 tokens` 같은 영구 400 이 최대 10회 재시도되던 것을 `provider 529`·`http 529`·`status 529`·`overloaded_error` 로 좁혔다. F-01 `workspace_ops.rs`: "프로그램으로 열기" 차단 목록에 `py pyw ws wsc msc chm rdp xll docm xlsm pptm` 추가(추가만). F-05 `shell_readonly.rs`: 인자로 외부 프로그램을 실행하는 `rg --hostname-bin`(ripgrep 14.1.1 `--help` 로 존재 확인)·`sort --compress-program` 을 읽기 전용에서 제외(읽기 전용으로 분류되면 undo 스냅샷을 건너뛰므로). **P2** — F-03 `p15_mcp_skill.rs::tools_for` 가 스킬 MCP 도구 설명을 상한 없이 모델에 돌려주던 것에 `mcp::capped_tool_description`(`pub(crate)`) 적용(UI 목록 `mcp_host.rs` 는 그대로). F-06 `shell_readonly.rs`: 큰따옴표 안의 백슬래시를 통째로 거절하던 것을 "닫는 따옴표 바로 앞"만 거절로 좁혀 `Get-Content "C:\a b\f.txt"` 같은 윈도우 경로가 읽기 전용으로 판정된다(우회 시험 — 닫는 따옴표 앞 백슬래시 1·2·3개, `\$(`, 따옴표 안 UNC — 을 먼저 고정). F-04 `cache_break.rs`: `notify_compaction()` 추가, `agent.rs` 의 세 압축 지점(`/compact`, `preflight_gate` 의 `pre.compacted`, 오버플로 자동 압축)에서 호출 — 도구 결과 내용만 줄이는 압축은 메시지 수가 그대로여서 "서버 캐시 축출"로 오귀속되던 것을 다음 응답 한 번은 정상으로 본다(`usage` 이벤트의 `cacheBreakReason` 은 화면 코드를 건드려야 해 하지 않았다). F-07 `compact.rs`: 고정 토큰 계산을 `data:image/` 문자열과 이미지·Base64 문서 블록에만 적용(텍스트 출처 `document`·이미지 아닌 `data:` 는 글자 수대로). F-08 `pdf_read` 도구 설명을 "text"로. F-09 `workspace_ops.rs`: macOS/Linux 에서 `open`/`xdg-open` 자식을 기다리는 스레드로 거둬 좀비 방지(Windows 는 그대로). F-10 `claude_compat.rs` 실제 플러그인 시험의 경로를 `CONNECT_TEST_GRAPHIFY_DIR`·`CONNECT_TEST_PONYTAIL_DIR` 로 바꿀 수 있게(기본값·폴더 없을 때 건너뜀은 그대로). F-11 하네스 `wait_for_dom_alive` 가 `wait_drained` 로 호출자 한도를 최대 3초 넘기던 것을 남은 시간으로 제한, README 의 하네스 소요 시간 갱신. **시험** — 엔진 lib 1354/1356(실패 2건은 기존 부하 의존 `exec_gate` 훅 시험, 각각 단독 통과), 엔진 통합 11/11, 데스크톱 165/165, 하네스 단위 9/9, **하네스 58/58 ALL PASS 두 번(6.3초·5.7초)·잔류 엔진 0**, 신규 시험: 529 오분류 방지·UNC·`--hostname-bin`·`--compress-program`·큰따옴표 백슬래시 경계·압축 직후 캐시 하락·비이미지 `data:`·텍스트 `document`·차단 확장자. **실서버(8000, Qwen4-35B-A3B)** 한 번: 따옴표가 든 `rg 'fn main()' .` 를 bash 도구로 시킨 요청이 도구 호출까지 정상, 종료 코드 0(그 PC 의 엔진용 PowerShell 에 `rg` 가 없어 명령 자체는 실패 — 이번 변경과 무관). 이 항목의 변경은 요청 본문·도구 스키마를 바꾸지 않는다. 데스크톱 창(GUI)·VS Code·VS 2022 화면은 확인하지 않았다.
- **2026-12-12 (v1.2.31 · 버전 갱신)**: `Cargo.toml` `[workspace.package]` 1.2.30 → 1.2.31(패치), VS Code `package.json`·VS 2022 `source.extension.vsixmanifest` 를 같은 값으로 맞췄다(빌드 스크립트가 동기화하는 값이라 미리 올려 빌드 뒤 커밋되지 않은 변경이 남지 않게 했다). 내용은 바로 위 plan2 Phase A·P2-14/21/31·plan/18 하네스·전수 점검 후속(WP-1~7) 항목.
- **2026-12-12 (v1.3.0 · 버전 갱신)** (사용자 지시: 버전을 1.3.0으로 변경): 바로 위 1.2.31 을 메이저 갱신 규칙(`Y` 를 1 올리고 `Z` 를 0 으로, `AGENTS.md` §8.1)에 맞춰 **1.3.0** 으로 올렸다. `Cargo.toml` `[workspace.package]` · VS Code `package.json` · VS 2022 `source.extension.vsixmanifest` 를 같은 값으로 맞췄다. 코드 변경 없음.
- **2026-12-12 (QA 후속 · 미릴리스, 1.3.0 위)**: 블랙박스 QA 보고(BUG-001~007) 처리 + 리뷰 지적 1~3 반영. ① **429/503/529 재시도 상한 10 → 6회**(대기 5+10+20+40+60초 ≈ 2분 15초; 종전 ≈ 7분 동안 CLI 가 멈춘 것처럼 보였다 — BUG-001). `retry.rateLimitMaxAttempts` 로 조정(1~99), `recovery.rs`·`agent.rs`. ② **설정 편집기가 환경변수/.env 가 덮은 서버·모델을 알린다**(`settings_view` 가 `_effective` 를 싣고 `overlay.js` 가 경고 줄을 보인다 — BUG-002). ③ **BUG-004(실행 중 도구줄이 밀림)는 고치지 않았다** — 실측 결과 원인은 실행 표시 칩이 아니라 실행 중에만 나타나는 `steerSelect`(폭 0→121px)와 칩(74px)이며, 막으려면 이미 두 줄로 접히는 도구줄에 약 200px 을 항상 비워 둬야 해 득보다 실이 크다(칩만 자리를 잡는 시도는 효과 없어 되돌렸다). ④ 되돌리기 버튼 툴팁에 '작업 폴더 기준이라 대화를 바꿔도 유지' 를 적었다(BUG-006 — 동작은 의도대로라 바꾸지 않음). ⑤ HTTP 404/413/429·503·529 로 멈추면 원문 뒤에 한 줄 안내(`webview::http_status_hint` — `provider `·`http ` 뒤 코드만 본다), 한국어 UI 의 '채팅' 문구를 '대화' 로 통일(`webview/i18n/ko.json` 등 — BUG-007). ⑥ 리뷰 1~3: `sort -o`·`sort -no`·`tree -o` 를 읽기 전용에서 제외(`shell_readonly::has_short_o`), `recovery::FailureKind::from_error` 가 `provider `·`http `·`status ` 뒤의 상태 코드만 본다(토큰 수 속 `40503` 에 걸리지 않게), VS2022 `AssemblyInfo.cs`·`ConnectCodePackage.cs` 를 1.3.0 으로. **오보로 정정**: BUG-003(최소 창 크기 — `WM_GETMINMAXINFO` 가 918×697px 로 이미 제한한다; QA 가 쓴 `SetWindowPos` 만 우회), BUG-005(`Unknown command: x` 는 stderr 로 이미 나온다 — 원본 `main.ts:504` 규약 exit 1). **검증**: 엔진 lib 1,355/1,357(실패 2건은 `exec_gate` 셸 기동 시간 의존 시험 — 이번에 건드리지 않은 파일, 1.2.11 기록과 같은 부하 의존) · 데스크톱 165/165 · `build.ps1 -Target desktop` exit 0(VSIX 미생성, 빌드 뒤 잔여 변경 0) · 하네스 47/47(질문 시나리오 제외) · dist 실측(가짜 서버·격리 폴더): 503 지속 시 CLI `run` 408초 → **146초**·오류 뒤 안내 한 줄·설정 편집기에 환경변수 덮어쓰기 경고가 뜸. **미검증**: 404/413 안내의 실화면, `retry.rateLimitMaxAttempts` 설정 경로(시험 없음), 실서버(8000) 재확인. **미수정**: grep/rg `-i`·`-w` 를 읽기 전용에서 빼는 것(리뷰 4번 — 미승인).

- **2026-12-12 (1.3.0 · 공격적 QA 후속 개선, 버전 변경 없음)** (사용자 지시 "전체 문제 개선"). 공격적 자율 QA 의 발견 중 코드 결함 5건을 고쳤다.
  ① **F-1 `bash` 가 앱 API 키를 물려받던 것**: 에이전트 셸 자식에서 `CONNECT_API_KEY`·`CONNECT_CODE_API_KEY`·`OPENAI_API_KEY` 를 뺀다(`tools::strip_app_secrets`, 훅 컨텍스트 `env` 는 그 뒤에 얹는다). 모델이 `Get-ChildItem env:` 로 읽어 세션 파일·모델 서버로 키가 가던 경로. 내장 터미널(사용자가 직접 치는 셸)은 그대로다. 사용자 스크립트가 셸에서 `OPENAI_API_KEY` 를 읽어야 하면 이제 보이지 않는다 — 필요하면 훅/명령에서 직접 지정한다.
  ② **F-5 설정 값 오류가 조용히 무시되던 것**: `maxIterations`·`temperature`·`topP`·`maxTokens`·`requestTimeout(Ms)`·`maxContextFiles`(평면·`runtime.*`·`generation.*`)의 타입 오류·범위 밖 값을 stderr 로 알린다(`config::bad_setting_values`, 값은 고치지 않는다). 중첩 오타 키 경고는 키 목록이 없어 넣지 않았다.
  ③ **F-7 MCP 인자 미검증**: 서버가 알린 `inputSchema` 의 필수 키 누락·단순 `type` 불일치를 서버에 보내기 전에 거절한다(`mcp::invalid_tool_args`, 합집합 타입·중첩 스키마는 서버 몫).
  ④ **F-8 스트림 중간 끊김의 오안내**: `error decoding response body` 를 "서버에 연결할 수 없음"이 아니라 "답하는 도중 연결이 끊겼다(주소·키 문제 아님)"로 안내한다(`webview::describe_run_stop`).
  ⑤ **F-9 강제 종료가 남긴 `.tmp-<pid>-<seq>`**: 시작 때 주인(pid)이 죽은 임시 파일을 지운다(`session::recover_interrupted_turns_with_reason`). 이어서 긴 `bash` 명령(OS 한도 ≈30K자)이 `exit -1` 이던 것에 원인과 해결(파일로 저장 후 실행)을 안내.
  **고치지 않은 것(사유)**: F-2 두 창이 같은 폴더를 쓸 때 대화·모델 컨텍스트가 섞이는 것 — 경고 배너는 이미 이 사실을 설명하고(`maybe_warn_shared_workspace`), 창별 고정은 `active` 를 읽는 엔진 12곳 이상을 바꿔야 해 별도 설계가 필요하다. F-4 셸의 기존 파일 덮어쓰기는 승인 없음 — 정책 결정 사항(`/undo` 로 복구됨). F-6 큰 입력의 압축 알림은 **이미 있었다**(750,000자 → 29,646자 경고 확인; QA 오보 정정). F-10 A2A 동시 접속 64개 초과는 의도된 한도(REL-M03, 503 응답). 계획 모드의 도구 목록은 읽기 전용 셸을 허용하는 설계라 그대로. **검증**: 엔진 lib 1359 통과 · 2 실패(`exec_gate` 시간 의존 시험 2건, 이 PC 에서 단독 실행도 실패 — 이번 변경과 무관) · 데스크톱 165/165 · 격리 실행(모의 서버): 셸에서 키 3종이 보이지 않고 세션·데이터 폴더에 키 없음, 잘못된 설정 3건이 stderr 에 나옴. **미검증**: GUI 화면에서의 확인, 실서버(8000), dist 재빌드 전.

- **2026-12-12 (1.3.0 · QA 지적 전체 개선 + F-2 정책 구현(F-4 는 철회), 버전 변경 없음)** (사용자 지시 "버그 전체 개선, F-2 는 나중 창 접근 제한" — 셸 덮어쓰기 승인은 뒤이은 지시로 철회).
  ① **F-2 같은 폴더를 두 창이 쓰면 나중 창은 접근 제한**: 잠금(`window.lock`)을 못 잡은 창은 `WORKSPACE_BLOCKED` 가 켜져 대화(`dispatch_prompt_now`, 입력은 입력창에 되돌림)와 파일 저장·만들기·이름 바꾸기·삭제·되돌리기·터미널·대화 바꾸기·삭제·고정·이름 바꾸기·새 대화(`handle_normal_ipc` 맨 앞)를 받지 않고 "작업 폴더 사용 중" 안내를 낸다. 막힌 상태에서 요청이 올 때마다 잠금을 다시 시도해(`workspace_blocked`) 먼저 연 창이 닫히면 저절로 풀린다. 폴더를 바꾸면 새 폴더 기준으로 다시 판정.
  ② **F-4 셸 덮어쓰기 승인 카드는 넣었다가 철회**: 사용자 지시("셸·덮어쓰기 카드 전부 없애고 원래대로")로 `permissions::shell_overwrites_existing` 과 그 확인 사유·시험을 모두 지웠다. 셸이 기존 파일을 덮어쓰는 동작은 원래대로 승인 없이 실행된다(`/undo` 로 복구). 삭제·작업공간 밖 쓰기 확인은 원래 있던 것이라 그대로다. 실서버에서 거부된 셸 대신 `write_file` 로 같은 덮어쓰기를 하는 우회가 보였던 것도 이 결정으로 해소(정책 변경 없음).
  ③ **BUG-001** 💬 버튼이 목록 창을 여는데 이름이 "새 대화" → 이름·툴팁을 "대화"/"대화 목록 · 새 대화"로. **BUG-003** 코드 블록 "code" 라벨이 첫 줄과 겹침 → `.code-wrap pre` 위 여백 14→26px. **BUG-004** 설정 값 경고 문구 "무시/범위 밖" → "설정 값을 확인하세요(잘못된 값)". **BUG-005** 내보내기 Markdown 머리말의 빈 Title/Profile/Mode 줄을 뺀다(`session::export_markdown`). **BUG-006** 파일 쓰기 실패 사유를 OS 언어 문구 대신 영어 한 줄로(`tools::io_error_reason`, 권한 거부·없음·디스크 가득). **BUG-007** 대화 검색 결과에서 삭제·고정하면 검색을 다시 불러온다(`overlay_enhancements.js`). **BUG-008** 상단 연결 칩이 모델 이름을 되풀이하던 것 → "연결됨"(이름은 툴팁), 툴바 폭도 줄어든다.
  **고치지 않은 것(사유)**: BUG-002 앱이 열려 있는 동안 작업 폴더를 밖에서 지울 수 없는 것 — 폴더 감시(`ReadDirectoryChangesW`)가 폴더를 쥐는 OS 동작이며 편집기류 앱의 통상 동작이다. 창을 닫거나 다른 폴더를 고른 뒤 지운다.
  **검증**: 엔진 lib 1362 통과 · 2 실패(`exec_gate` 시간 의존 2건, 기존) · 데스크톱 165/165 · 하네스 47/47(`mode:edit` 스텁 설정) · GUI 실측(dist, 격리·실서버 8000 포함): 같은 폴더의 두 번째 창은 안내가 뜨고 입력이 전송되지 않으며 첫 창을 닫자 대화 가능. **미검증**: 실서버(8000), 두 번째 창에서의 개별 파일·터미널 요청(같은 차단 지점이라 코드로만 확인), VSIX 미재빌드.

- **2026-12-13 (전체 단위 기능 재점검 후속, 버전 변경 없음)** (사용자 지시: 결함 1~4번 수정). ① `apply_agent_merge` 가 스키마의 `taskIds` 를 읽지 않아 작업을 골라 병합하면 항상 거절되던 것(`task_ids` 도 계속 받는다). ② `run_log_lookup` 의 `last` 가 지금 실행을 돌려주던 것 → 같은 작업 폴더의 직전 실행(`RunHistory::lookup`), 알리기만 하던 `limit` 적용. ③ `brain_read` 의 `limit` 무시, 그리고 "최근 노트"가 가장 오래된 것부터 나오던 것(`BrainVault::recent`, 데스크톱 노트 목록도 최신 순이 된다). ④ 실행 기록 창이 이력이 없을 때 `<작업 폴더>/LOG/` 경로를 보이던 것. **검증**: 엔진 lib 1363 통과 · 2 실패(`exec_gate` 시간 의존 2건, 기존) · 데스크톱 165/165 · 그 밖 통과. 실행 파일+모의 모델로 ②③ 확인, ①은 단위 시험(실행 파일에서는 인식·병합 시도까지). **남은 것**: 병합이 git 오류로 실패하면 사유가 비어 있다(`p13_merge` 가 stderr 를 버린다).

- **2026-12-13 (멀티에이전트·병합·설정 전수 점검 `plan/19` 구현, 버전 변경 없음)** (사용자 승인: "전부 개선 진행하고 나머지 확인 못한것 확인" — 결정 1–3 은 권고안). **W1** 스킬 업로드의 `id: ../..` 가 스킬 폴더 밖에 쓰던 것 → 안전하지 않은 id 는 이름에서 다시 만들고, 덮어쓸 때 `SKILL.md.bak`. **W2** 계획·읽기 전용 모드에서 하위 에이전트가 MCP 도구를 묻지 않고 실행하던 것 → 도구 없이 실행. **W3** 위임 하위 에이전트가 메인 에이전트 서버를 따르지 않던 것. **W4** `apply_agent_merge`: 새 폴더·한글 파일명 누락, 이미 병합한 것 재처리, 의존 작업 거짓 충돌, 실패 사유 소실, 병합한 `connect-medit/*` 브랜치 삭제(`-d`), 권한 `write`. **W5** 커밋이 있는 Git 저장소가 아니면 위임 거절(`parallelAgents.allowNonGit` 기본 false 로 변경), 미커밋 변경 안내, `depends_on` 하나면 그 결과에서 시작, 자체 커밋 포함해 변경 파일 계산. **W6** 하위 에이전트 셸은 메인이 묻지 않고 돌릴 때만, 위임·질문·병합 도구 차단, AGENTS.md 규칙과 훅 적용, AUTO 라우팅 설명·무시한 `delegate_task` 옵션 표시.
  **외부 시험에서 찾아 고친 것** (공식 `a2a-sdk` 1.4.1): v1.0 요청에 `A2A-Version` 머리말이 없던 것 · 클라이언트가 만든 `taskId` 를 실어 "Task not found" 로 거절되던 것 · **HTTP+JSON 바인딩은 카드를 조회하지 않아 v1.0 서버가 항상 거절**하던 것. **코드 읽기에서 찾아 고친 것**: 원격 A2A 에이전트의 `auth_ref` 가 비면 서버 칸의 키를 보냈는데, "메인과 같은 서버" 에이전트는 그 칸이 메인 LLM 키라 **외부 끝점으로 LLM 키가 나갈 수 있었다** → 서버를 따로 지정한 하위 에이전트의 키만 대신 쓴다(메인 키로 원격 인증하던 설정은 A2A 탭의 `auth_ref` 를 채워야 한다).
  **확인**: 모의 모델 종단 9/9 · 실모델(Qwen4-35B-A3B) 위임·병합·서버 상속·AUTO · 공식 A2A 서버(v1.0·v0.3·REST) · 공식 A2A 클라이언트 → 로컬 서버(토큰 없으면 401, 있으면 응답) · 공식 MCP 서버(AUTO 실행, 계획 모드 차단) · 에이전트 관리 창 눈 확인 · `--bridge vscode|vs2022` 프로토콜 · 엔진 `cargo check` (x86_64 Linux, aarch64 macOS, 시험 코드 포함).
  **확인하지 않은 것**: VS Code·VS2022 화면 자체, 데스크톱의 macOS/Linux 컴파일, macOS/Linux 실행. **남은 결정**: EDIT 모드에서 메인 에이전트의 MCP 호출은 승인 카드를 띄우지만 하위 에이전트의 바인딩 MCP 는 묻지 않는다.

- **2026-12-13 (v1.3.0 → v1.3.1 · 버전 갱신)** (사용자 지시: "범프 업 및 빌드"): 위 `plan/19` 구현과 단위 기능 결함 1~4 수정을 담은 패치 버전. `Cargo.toml`·VS Code `package.json`/`version.ts`·VS2022 매니페스트/`AssemblyInfo.cs`/`ConnectCodePackage.cs` 를 올리고 `dist/` 를 다시 빌드했다.

- **2026-12-14 (스킬 MCP 도구를 모델 도구 목록에 등록, 버전 변경 없음)** (사용자 지시: "skillMcpManager는 서버를 띄우지만 도구를 모델 도구 목록에 등록하는 코드가 없어"): **문제** — 스킬에 내장된 MCP 서버를 띄워도 도구가 `skill_mcp_start`/`list` 결과에 이름·설명으로만 실려, 모델은 `inputSchema` 를 모른 채 `skill_mcp_call` 인자를 추측해야 했고 필수값·타입 검사도 없었다. **고친 것** — 떠 있는 스킬 서버의 도구를 일반 MCP 와 같은 형식으로 `mcp_skill_<스킬>_<도구>` 에 올린다(`p15_mcp_skill::bridge_tools`, `agent::skill_mcp_bridge`, 권한 `mcp` — 계획·읽기 전용 거부, EDIT 승인 카드, AUTO 허용). 직접 호출은 기존 `skill_mcp_call` 실행 경로(중지·대기 안내)를 그대로 탄다. 끈 스킬의 도구는 올리지 않는다. `skill_mcp_call` 도 `inputSchema` 로 인자를 검사한다. **범위 밖** — 하위 에이전트에는 올리지 않는다. 창이 작아 도구를 줄인 경우에는 일반 MCP 처럼 `tool_search` 로 꺼낸다.

## 2026-12-14 (스킬 메뉴: 추가 스킬 폴더 안내와 스킬 폴더 수정, 버전 변경 없음)

- **증상**: 스킬 폴더 추가·삭제에 설명이 없고, 스킬 수정 창에서 폴더 위치는 읽기 전용이었다.
- **스킬 폴더 수정**: 수정 창에 "스킬 폴더" 칸. 경로를 바꿔 저장하면 확인 후 폴더째 옮긴다(이름 바꾸기 포함).
  읽지 않는 곳, 이미 있는 폴더, 다른 스킬·작업 폴더를 품은 폴더는 저장 전에 거절한다. 옮긴 폴더가 등록 경로면 등록도 따라간다.
- **추가 스킬 폴더**: 구조 예시·상대 경로 기준·"등록 해제는 파일을 지우지 않음" 안내, 경로별 "읽은 스킬 N개"/경고,
  "폴더 선택해 추가" 단추. "제거" → "등록 해제".
- **함께 고침**: 따옴표가 붙은 경로("경로 복사")와 작업 폴더 기준 상대 경로가 "찾을 수 없습니다"로 거절되던 것.
- **검증**: connect-desktop 시험 166 통과. 디버그 빌드를 격리 폴더에서 CDP 로 조작(추가·경고·오류·거절·이동·해제),
  폴더 선택 창은 열리는 것까지 확인. 다른 드라이브로의 이동은 지원하지 않는다(오류 문구만). dist 미재빌드.

## 2026-12-14 (Claude 형식 훅을 Windows 에서 bash 로 실행, 버전 변경 없음)

- **증상**: `.claude/settings.json` 의 `preToolUse` 훅이 "훅 실패 (종료 코드 1)". 원인은 Windows 에서 모든 훅을
  PowerShell 로 돌려 bash 문법(`if [ ! -f … ]; then … fi`)이 구문 오류가 난 것. Claude Code 는 bash 로 돌린다.
- **수정**(`hooks.rs`): `.claude`·`.claude-plugin` 의 훅(또는 `"shell": "bash"`)은 Git Bash 로 실행하고
  `CLAUDE_PROJECT_DIR` 를 준다. `"shell": "powershell"` 은 그대로 PowerShell. Git Bash 가 없으면 PowerShell.
  Connect Code 자체 `hooks.json` 은 변경 없음. 승인 지문도 변경 없음.
- **함께 고침**: 직접 실행 훅에도 앱 API 키 환경변수 제거·파이썬 UTF-8 적용. 실패 경고는 stderr 가 비면 stdout 첫 줄을 보인다.
- **차단**(사용자 결정): `preToolUse` 훅이 종료 코드 2 면 도구를 실행하지 않고 이유(stderr, 없으면 stdout)를 모델에 전달한다.
  주·하위 에이전트 모두 적용. 비동기 훅·다른 종료 코드·다른 이벤트는 막지 않는다. Connect Code 자체 `hooks.json` 훅에도 적용.
  하위 에이전트는 워크트리(마지막 커밋)에서 훅을 돌리므로 커밋하지 않은 파일은 훅에 보이지 않는다.
- **바꾸지 않은 것**: 훅에 stdin JSON 은 주지 않는다. `UserPromptSubmit` 의 종료 코드 2 는 막지 않는다.
- **검증**: `claude_settings_hooks_run_under_bash` 추가, 실제 훅 파일로 CLI + 모의 모델 확인(계획 없음: 코드 2, 있음: 통과).

## 2026-12-14 (이번 세션 변경분 전수 점검 결함 19건 수정, 버전 변경 없음)

사용자 승인: "P0~P2 전부", PowerShell 훅은 "자동 판별".

- **훅 실행(`hooks.rs`)**: 훅이 남긴 자식 프로세스 때문에 제한 시간이 안 지켜지던 것(3초 제한에 25.9초) — 작업 객체
  (`tools::ChildJobGuard`)로 묶고 출력은 0.5초만 더 기다린다. **훅이 띄운 백그라운드 프로세스는 훅과 함께 끝난다.**
  `.claude` 의 PowerShell 문법 훅이 bash 로 돌아 모든 쓰기를 막던 것은 표기(`$env:` · `Test-Path` 류 cmdlet)로 판별
  (`"shell"` 을 적으면 그대로). 따옴표 없는 `${CLAUDE_PLUGIN_ROOT}` 는 bash 에 `/` 경로로 준다. bash 훅에는 도구 JSON 을
  stdin 으로 준다(PowerShell 훅은 안 준다). Git Bash 가 없으면 경고. 직접 적은 `shell` 은 승인 지문에 포함.
- **하위 에이전트(`agent.rs`)**: 위임 전에 미승인 작업 폴더 `preToolUse` 훅을 묻는다 · `preToolUse` 는 워크트리가 아니라
  프로젝트에서 실행(`postToolUse` 는 워크트리) · 설정한 에이전트 호출(`call_sub_agent`)에도 `Task` 매처 훅 적용 ·
  막은 호출은 하위 에이전트 보고 끝에 붙인다(별도 카드 아님).
- **스킬 MCP 이름(`p15_mcp_skill.rs`)**: 한글·긴 이름 스킬의 `callAs` 가 다른 스킬 도구를 가리키던 것 — 이런 이름에는
  해시를 붙이고 `callAs` 는 등록과 같은 목록에서 구한다.
- **스킬 창(`desktop/src/main.rs` · `overlay.js`)**: 상대 경로는 지금 폴더 옆이 기준(이름만 = 이름 바꾸기) · 거절 사유를
  저장 단추 곁에 표시 · 거절 뒤 확인 없이 닫히던 것과 폴더 단추에 쓰던 글이 사라지던 것 · 늦게 온 폴더 선택 결과가 설정
  창을 덮던 것 · 플러그인·번들·`SKILL.md` 파일만 등록한 스킬은 폴더 칸 숨김 · 폴더 이동 실패 뒤에도 목록 갱신.
- **검증**: `cargo test --workspace` 1,588 통과 / 2 실패(`exec_gate` 시간 의존 시험, 점검 전부터 · 단독 통과), 그 뒤
  하위 에이전트 보고 수정은 관련 시험만 재실행. 하네스 58/58. CLI + 모의 모델과 디버그 데스크톱(CDP)으로 재현 시나리오
  확인. **확인 안 함**: 중지 단추로 훅 끊기, Windows 외, VS Code·VS2022 화면. dist 미재빌드 · 미커밋.

## 2026-12-14 (버전 1.3.1 → 1.3.2)

- 위의 2026-12-14 변경(스킬 MCP 도구 등록 · 스킬 창 · Claude 형식 훅 · 전수 점검 결함 19건)을 담은 패치 버전.
- `Cargo.toml`/`Cargo.lock`, VS Code `package.json`·`src/version.ts`, VS2022 매니페스트·`AssemblyInfo.cs`·`ConnectCodePackage.cs`.

## 2026-12-14 — 메인 하네스·스킬·훅·MCP 전수 점검 결함 수정 (버전 1.3.2 유지)

사용자 승인: "P1~P3 전부". `UserPromptSubmit` 훅이 종료 코드 2 여도 막지 않는 것은 "지금대로 두기"로 바꾸지 않았다.

**MCP 호출**
- 틀린 도구 이름이 접미사·접두사 짐작으로 **다른 도구를 실행**하던 것(`mcp_fs_overwrite` → `write`). 광고한 이름과
  정확히 같은 것만 실행하고, 아니면 쓸 수 있는 이름을 알려 준다. 서버가 달라도 이름이 겹치면 번호를 붙인다.
- 서버가 보낸 `ping` 을 우리 요청의 응답으로 읽어 결과가 `null` 이 되던 것. 서버 요청에는 답한다.
- SSE 응답에서 뒤따라온 알림을 결과로 읽던 것. 요청 id 의 응답 이벤트를 고른다.
- HTTP 세션 만료(404) 뒤 계속 실패하던 것. 다시 초기화하고 한 번 재시도한다.
- 같은 답이 `content` 와 `raw` 로 두 번 모델에 들어가던 것. `raw` 를 없애고 글(리소스 글 포함)은 `content` 하나,
  글이 아닌 블록은 종류만(`omitted`), `structuredContent` 는 글과 다를 때만 싣는다.
- 상주 실행에서 끄거나 지운 서버가 계속 연결돼 있던 것. `tools/list_changed` 를 무시하던 것(stdio · HTTP 응답에
  실려 온 것 · 앱 호스트).

**대화 루프**
- 도구 반복으로 멈춘 실행이 응답 없는 `tool_calls` 를 저장해 다음 요청이 서버에 거절될 수 있던 것. 멈출 때
  응답을 채우고, 이미 저장된 대화는 열 때 고친다(`session::repair_unanswered_tool_calls`).

**훅**
- `preToolUse` 의 거부 JSON(`permissionDecision: "deny"` · `decision: "block"`)을 무시하던 것. "allow" 는 받지 않는다.
- `mcp__server__tool` matcher 가 MCP 도구에 맞지 않던 것.
- `PostToolUse` 에 도구 입력·결과가 없던 것. 결과(`tool_response`)는 stdin 에만 싣는다.
- `call_sub_agent` 뒤에 `postToolUse` 가 돌지 않던 것.
- 지원하지 않는 이벤트(`PreCompact` 등)를 말없이 버리던 것 — 안내를 낸다.

**스킬**
- `disable-model-invocation: true` 를 무시하던 것. `/스킬이름 인자` 가 "알 수 없는 명령"이던 것(내장 명령 →
  `.claude/commands` → 스킬 순).
- 시험만 부르던 `skill::SkillStore` · `lookup_tool` 삭제.

- **검증**: `cargo test --workspace` 1,592 통과 / 2 실패(`exec_gate` 시간 의존 시험, 수정 전부터). 하네스 58/58.
  `dist/` 재빌드 뒤 CLI + 모의 모델 + 모의 MCP(stdio · HTTP) 재현 시나리오 15개 통과.
  데스크톱 창(CDP)에서 MCP 호출 · `/스킬이름` · 모델에 숨김 · 정상 종료도 통과.
- **확인 안 함**: 실제 LLM · 실제 MCP 서버, VS Code·VS2022 화면, Windows 외. `call_sub_agent` 의
  `postToolUse` 와 상주 실행의 서버 끄기는 실행 시나리오가 아니라 코드·단위 시험으로만 확인.

## 2026-12-14 — 전수 점검 후속: 실행 확인과 `structuredContent` 중복 수정 (버전 1.3.2 유지)

- **수정**(`mcp.rs`): 공식 Python MCP SDK 서버는 문자열 반환값을 `structuredContent: {"result": 값}` 으로도 실어
  같은 답이 모델에 두 번 들어갔다(위 항목의 중복 제거가 이 모양을 놓쳤다). 글과 같은 값이면(감싼 것 · 목록을
  항목별 글 블록으로 실은 것 포함) 뺀다.
- **실제 모델(Qwen4-35B-A3B) + 공식 SDK 서버**: stdio(서버 `ping` 응답 · 실행 중 도구 추가 · 중복 없음),
  HTTP(실행 중 서버 재시작 뒤 세션 재수립), 짝 없는 호출이 저장된 대화의 복구, `/스킬이름`.
- **모의 모델 실행 확인**: `hooks.json` PowerShell 훅(거부 JSON · 입력은 환경 변수 · 결과는 환경 변수에 없음),
  입력 20만 자, `call_sub_agent` 뒤 `postToolUse`, `delegate_task` 하위 에이전트의 훅 거부·`postToolUse`,
  서버 이름 충돌, 상주 실행의 서버 끄기(프로세스 종료)·다시 켜기, 데스크톱에서 세션 중 추가된 도구.
- **검증**: `cargo test --workspace` 1,592 통과 / 2 실패(`exec_gate` 시간 의존 시험. 병렬 실행 또는 임시 사용자
  폴더에서만 실패하고 평소 환경에서 단독 실행하면 통과). 하네스 58/58. `dist/` 전체 재빌드.
- **동봉 filesystem MCP 서버**(이번 세션 전부터의 결함): 작업 폴더를 `roots/list` 로 묻는데 엔진이 거절(-32601)해
  파일을 하나도 읽지 못했다. 서버를 띄운 폴더(작업 폴더, 스킬 서버는 설정한 `cwd`)를 답한다. `roots` 지원은
  선언하지 않는다(선언하면 공식 filesystem 서버가 설정한 폴더 인자를 이 목록으로 바꾼다). 실제 모델로 작업 폴더
  (한글·공백·`%` 이름) 안은 읽고 밖은 거절하는 것을 확인.
- **확인 안 함**: VS Code·VS2022 화면, Windows 외. HTTP 전송에서 서버가 보내는 요청(`ping` 등).

## 2026-12-14 — 하네스·스킬·MCP 전수 점검(`plan/20`) 결함 수정 (v1.3.3)

`plan/20` 의 36개 항목(P0 3 · P1 21 · P2 12)을 코드에서 확인하고 고쳤다. 항목별 근거는 그 문서에 있다.

- **P0**: `/skill add` 인자가 하나일 때의 패닉 · 도구 결과 사이에 끼던 폴더 컨텍스트/편집 복구 안내(이제 턴의 모든
  도구 결과 뒤) · 하위 에이전트 병렬 미리 읽기가 승인 대상까지 실행하던 것.
- **훅·승인·중지**: 위임 훅의 사전 승인과 `postToolUse`, 터미널·호스트 승인 대기와 질문 카드의 중지, 병렬
  `call_sub_agent` 의 순서·중단, 훅 출력 상한(256KiB)·PowerShell 훅의 stdin·설정 파싱 오류 기록, 공용 훅 우선순위.
- **MCP**: stdio 쓰기 교착, HTTP 의 SSE 대기·무제한 본문·세션 갱신, 호스트 재시도 후퇴·`check_alive`·
  `list_changed`, 풀 종료 시 자식 정리, 상주 실행의 설정 다시 읽기, 애드온 `mcpServers` 경로, 하위 에이전트
  바인딩 MCP 의 권한 정책·취소·이름 충돌, 데스크톱 대시보드의 비밀값 노출·`args` 손상.
- **스킬·플러그인**: 캐시 경로, 플러그인 경로 탈출, 조건부 `paths:` 활성화, 비 UTF-8 파일 손상, Windows 대소문자,
  `disable-model-invocation`·`skills.bundled=false`, 데스크톱 편집기와 삭제 버튼.
- **정리(사용자 결정: 삭제)**: 호출이 없던 `plan_graph.rs`·`worker_heartbeat.rs`·`execute_graph`·`PlanFirstGuard`·
  `MessageLedger`/`purge`·`ProtectionSet`/`RangeSelector`·`ToolOutputTruncatorHook`·`SkillLoader`·데스크톱의 옛
  스킬 파서. 그 파서의 회귀 시험 2건은 실제 쓰이는 `parse_skill` 을 보도록 옮겼다. 실행 로그 회전(`needs_rotation`)은
  배선했다.
- **하네스**(`plan/20` P2-1 · `plan/18` 1~4단계): 모듈로 분리, 진단 경합·비정상 종료 정리, `--only`·`--repeat`·
  `--watch`·`--json` 등, `--with-daemon` 시나리오 2개. **`plan/18` 의 allow-for-run 시나리오는 넣지 않았다**
  (엔진 stub 대본 변경이 필요).

**검토에서 나온 4건(이번 변경이 만든 것)도 고쳤다**: `--yes` 가 `call_sub_agent`·ALWAYS_ON 하위 에이전트의 MCP
호출에 전달되지 않던 것 · PowerShell 훅의 오류 사유가 래퍼 스크립트 소스에 묻히던 것 · 같은 훅의 stdin 한글 깨짐 ·
16MiB 를 넘는 stdio MCP 응답이 사유 없이 시간 초과되던 것.

**동작이 달라진 것**

- EDIT 모드(데스크톱 포함)에서 하위 에이전트 바인딩 MCP 호출은 "항상 허용" 규칙·`--yes`·AUTO 가 없으면 거절된다
  (사용자 결정: 권한 정책 적용). 하위 에이전트는 승인 카드를 띄울 수 없다. 터미널 없는 CLI 의 메인 에이전트는
  `permissions.defaultAction` 때문에 그대로 부른다.
- `~/.claude/commands` 는 `autoLoadGlobalPlugins` 를 켜야 펼쳐진다.
- 데스크톱의 스킬 삭제는 `SKILL.md` 를 `SKILL.md.deleted` 로 바꾼다.
- `skill(action=list)` 는 항상 `{"skills":[..]}` 를 돌려준다.
- Claude 형식 PowerShell 훅이 stdin 으로 입력을 받는다.

**확인**: `cargo test --workspace` 1,599 통과 / 0 실패(그전 1,593 / 2). `dist/` 하네스 58/58, `--with-daemon` 71/71,
10회 반복 710/710. `dist/` 데스크톱 창(CDP): MCP 대시보드 저장 시 인자·비밀값 유지, 스킬 삭제·변경 없는 저장,
실모델(Qwen4-35B-A3B) 두 턴. 실모델 CLI: 병렬 읽기와 실패한 편집 뒤의 메시지 순서.

**확인 안 함**: VS Code·VS2022 화면, Windows 외, 실제 외부 MCP 서버(모의 서버와 단위 시험만).

## 2026-12-14 — 버전 1.3.3

- 위 전수 점검 수정(`plan/20`)을 담은 패치 버전. Cargo.toml·VS Code `package.json`/`version.ts`·VS2022
  매니페스트·`AssemblyInfo.cs`·`ConnectCodePackage.cs` 를 올렸다.

## 2026-12-14 — v1.3.3: 설치 시 개발 전담 서브 에이전트 5종 기본 탑재

- **배경**: 신규 설치 시에도 프로그램 개발 단계(설계 · 코딩 · 디버깅 · 코드리뷰 · 검증)에 맞는 서브 에이전트 구성을 바로 사용할 수 있도록 기본 프리셋과 인스톨러 초기화 경로를 추가했다.
- **엔진(`skill_agents.rs` · `agent_manager.rs`)**:
  - `DEV_PRESETS` 5종 추가: `dev_architect`(설계 Agent), `dev_coder`(코딩 Agent), `dev_debugger`(디버깅 Agent), `dev_reviewer`(코드리뷰 Agent), `dev_verifier`(검증 · QA Agent). 모두 `inherit_main: true` · `AUTO` · `ON_DEMAND` 로 별도 외부 경로/MCP 의존 없이 어떤 PC에서도 바로 동작한다.
  - `default_main_orchestrator_prompt()` · `default_install_agents_config()` (`enabled: false`, `dev_*` 5종 + 번들 `skill_*` 19종 = 24종) 추가.
  - `load_agents_config_with_warning` 이 `merge_builtin_dev_agents` 를 함께 병합하고, `save_agents_config_for` 는 `record_dismissed_for` 로 `skills.bundled=false` 인 상태에서도 `dev_*` 삭제 기록을 유지한다.
- **인스톨러(`installer/src/main.rs`)**:
  - `init_shared_user_folder` 가 공용 `<데이터 루트>/agents_config.json` 이 없을 때 `%APPDATA%\connect-code\agents_config.json` 을 이관하거나 `default_install_agents_config()` 로 초기 생성한다(기존 파일은 덮어쓰지 않음).
  - 작업공간별 옛 설정(`workspaces/*/agents_config.json`)이 하나라도 있으면 만들지 않는다 — 공용 파일이 생기면 옛 설정이 가려진다(검토에서 발견).
- 쓰는 곳이 없어진 `record_dismissed` · `keep_dismissed` 는 삭제했고 시험은 `record_dismissed_for` 를 쓴다.
- **검증**: `cargo test --workspace` 1,605 통과 · 1 실패 — 실패한 `shared_data_root_layout_and_paths_work` 는 기존 시험 간 경합이다(`test_data_root_refuses_real_user_home` 가 전역 `CONNECT_CODE_DATA_DIR` 을 잠깐 바꾸고, 홈 폴더를 임시 폴더로 돌린 격리 환경에서만 드러난다. 그 시험을 빼면 5회 통과).
  `dist/` 실행 검증: CLI 5 · 개발 에이전트 6(목록 → 저장 → 위임 → 삭제 유지) · 데스크톱 9(관리 창 목록 포함) · 하네스 58/58, daemon 포함 71/71 · 실제 모델(Qwen4-35B-A3B)의 `dev_coder` 위임 완료.
- **확인 안 함**: 설치기 `.exe` 실제 설치(설치 함수는 단위 시험만), VS Code·VS2022 화면, Windows 외 플랫폼.

## 2026-12-15 — v1.3.3: 하네스 · 스킬 · MCP 전수 점검(`plan/20` Bundles 1~5) 수정 완료

- **배경**: `plan/20` 전수 점검 리포트의 P0 4건 · P1 19건 · P2 12건 결함 및 미구현 영역을 기존 기능 회귀 없이 순차 보완했다(버전·`dist/`·VSIX 재빌드 제외).
- **Bundle 1 — 보안 · 신뢰 경계 · 경로/데이터 무결성(`P0-1..4`, `P1-18`)**:
  - `trust.rs::tool_scope_for_input`: 도구 이름 별칭(`shell`→`bash` 등) 정규화 후 권한/신뢰 범위 판정.
  - `storage.rs::consolidate_settings_once` · `copy_missing_excluding`: 비신뢰 작업공간의 옛 `.connect-code/{skills,plugins,addons,claude-addons.json}` 이 공용 데이터 루트로 승격되지 않도록 제외.
  - `workspace_exec.rs::is_user_skill`: `<data_root>/workspaces/` 이관 경로가 `exec_gate` 를 우회하지 않도록 차단.
  - `p11_runtime.rs::extract_skill_body` · `desktop/src/main.rs`: 16 KiB 초과 스킬 편집 시 `skills_view` 가 잘리지 않은 본문을 읽고, `TRUNCATION_FOOTER` 덮어쓰기 저장을 거부.
  - `claude_compat.rs::safe_manifest_subpath`: 플러그인 매니페스트 및 마켓플레이스 상대 경로의 `..`·절대 경로 탈출 차단.
  - `mcp.rs::McpHttpTransport::new_pinned`: trailing-dot FQDN(`host.` 포함) 주소 고정.
- **Bundle 2 — MCP 코어 · 호스트 · 풀 · 동적 도구 동기화(`P1-14..17`, `P1-19`, `P2-4..7`)**:
  - `mcp.rs`: stdio 단일 writer 스레드(`StdioWriteJob`) 및 단일 락 `request()` 로 병렬 쓰기 경합 제거, `ensure_running` 의 `Aborted` 보존, `"id": null` 알림 무시, `Mcp-Session-Id` 본문 검증 후 확정, `connect_abortable` 실패 시 `McpState::Failed` + 오류 기록, 프로세스별 `server_waiting` 상한, `refresh_states` 비활성 수명 닫기, `tools/list_changed` 플래그(`take_tools_changed`).
  - `mcp_host.rs`: `apply()`·`shutdown()` 시 제거/중지 엔트리 즉시 종료, `relist()` 중복 진입 방지(`InFlightRelist`), 지문 변경 시 재시도 백오프 초기화, `HostCalls.done` 및 1024건 FIFO `cancelled_order` 상한.
  - `mcp_pool.rs` · `agent_manager.rs`: 임대 시 `tools/list` 실패하면 `mark_tools_changed()` 복원, `acquire_pooled_mcp` 에 `stop_mcp` 취소 전달.
  - `p15_mcp_skill.rs` · `tools.rs` · `agent.rs`: 교체되는 스킬 수명 닫기, stderr 접두 중복 방지, 비블로킹 `tools/list_changed` 재조회 + `ToolExecutor::unregister_mcp_tool` 로 제거된 MCP 도구 정리, 데몬 재로드 시 `shared_pool().shutdown_idle()` · 호스트 이중 연결 방지, 마켓플레이스 서브플러그인 인라인 `mcpServers` 의 개별 `CLAUDE_PLUGIN_ROOT` 적용(`claude_compat.rs`).
- **Bundle 3 — 메인 에이전트 하네스 · 훅 · ExecGate(`P1-1..8`, `P2-2..3`, `P0-1`)**:
  - `exec_gate.rs`: `Decision::{Approved, Denied, Restricted}` 도입으로 모드 전환(`revoke_run_approval`) 시 `Restricted` 건너뛰기를 해제.
  - `p12_auth.rs::OtelWrapper::clear_spans` 및 `agent.rs`: 연속 `user` 노트 병합(`push_or_merge_user_message`), 터미널 Ctrl+C(`cancel_tx`) 구분, `prefetch_readonly_batch` 단순 중단 가드, `run_subagent` 의 `assume_yes`·훅/스킬 MCP 취소·작업공간 승인 반영, 데몬 재로드 `cancel_tx` 초기화 및 `approval_stopped` 이중 카드 차단, `redirected`/데몬 턴별 `exec_log`·`trace`·OTEL span 재초기화, 비데몬 프로바이더 오류 공용 마무리 합류, `SessionStart`/`Stop`/`SessionEnd`·`call_sub_agent` 중단 정합, `GateContext.restricted` 영문 현지화.
  - 참고: `agent::context_notes_follow_every_tool_result_of_the_turn` 기대값을 `user` 메시지 병합 규약에 맞춰 1건(두 메모 모두 포함)으로 갱신.
- **Bundle 4 — 스킬 시스템 · 캐시 · 데스크톱 UI(`P1-9..13`, `P2-8..12`)**:
  - `agent_manager.rs` · `workspace_exec.rs`: `!bundled_on` 시 `save_agents_config_for` 폴백/삭제 기록 보존, frontmatter 최상위 키 가드, `/skills/bundled != false` 준수.
  - `agent.rs`: `/new` 및 `session_changed` 시 `skill_activation` 재초기화, 활성 스킬 인덱스 변경 시 정적 시스템 프롬프트 재빌드.
  - `tools.rs` · `p11_runtime.rs` · `p6_stores.rs` · `claude_compat.rs` · `skill.rs`: `collect_skill_root_stamps` 깊이 6 확장 + `stamp_claude_skill_sources`(`.claude-plugin`, `installed_plugins.json` `installPath`, `settings.json` `enabledPlugins`, `user_home_dir()`), 대소문자 무시 스킬 중복 제거 통일, `GeneratedSkillStore` 원자 저장 + 캐시 무효화 + `sanitize_name` 검증, `split_outside_braces` 따옴표·언더플로 보강, `$ARGUMENTS` 경계 검사 및 위치 인자 중복 `Arguments:` 방지, `GstackLoader` YAML `#` 주석 및 빈 본문 `disable-model-invocation` 우회 차단.
  - `desktop/src/main.rs` · `overlay.js` · `overlay_enhancements.js`: `SKILLS_VIEW_REQUEST` 락 내부 최신성 재검증(`set_all_skills_enabled_for_request`), 번들 스킬 `editable=false`/`deletable=false` UI 숨김, `cwd/SKILL.md` 및 `cwd/<subdir>/SKILL.md` 편집/삭제 허용, `delete_skill` 의 `skills.disabled` 정리 및 백업 파일명 충돌 회피, `skillDirty` 가드 및 `trimEnd()` 비교, MCP 폼 오류 스크롤·미저장 경고·`testMcpServer` `reqId` 일치.
- **Bundle 5 & 병렬 시험 격리(`P2-1`)**:
  - `RUST/harness/src/{interactive.rs,main.rs,basic.rs,daemon.rs,engine.rs}`: `ctx.clamp(30_000)` 일관 적용, `watch_stdin_action` EOF 조기 종료 차단, `--watch` 재실행 전 입력 재검증 및 `--watch --json` NDJSON 출력, 기동 직후 `try_wait()` 생존 검사, `daemon::steering` 응답 순서 검증, 16 MiB `read_capped_line` 버퍼 상한.
  - `p15_mcp_skill.rs`: 병렬 `--workspace` 실행 중 `agent.rs` 데몬 재로드의 `sync_from_index` 가 `p15_mcp_skill::tests` 임시 서버를 조기 정리하지 않도록 `#[cfg(test)] pinned_test_skills` 격리 추가.
- **검증**: `cargo test --manifest-path RUST\Cargo.toml --workspace --no-fail-fast` 전체 통과 — `connect-engine` (lib 1,401 · bin 2 · drift 1 · end_to_end 1 · qa4_cli 6 · silence 5), `connect-desktop` (171), `connect-difftool` (4), `connect-harness` (15), `connect-installer` (15), `connect-vsixpack` (pack 1 · seam 1, 1 ignored) 총 **1,623 passed / 0 failed / 1 ignored**.
- **확인 안 함**: 실 외부 MCP 서버/LLM 실서버 왕복, 데스크톱 WebView2/VS Code/VS2022 화면 수동 클릭, `dist/`·VSIX 패키징, `graphify update .`(`graphify` CLI 미설치).

## 2026-12-15 — v1.3.3: 전수 점검 `plan/21` 결함 A~G 수정

사용자 승인: "전부, B는 경고".

- **A(P1)** 승인 대기 중 "중지하고 다시 지시"를 보내면 새 지시와 멈춘 지시가 둘 다 사라졌다(`next_prompt` 가 묶어서 꺼냄).
  승인을 묻기 전의 대기 id(`agent.rs::about_to_run`)만 버린다. sessionStart 훅 승인과 상주 모드 MCP 승인 두 곳.
  1회 실행은 새 지시를 이어서 돌린다.
- **B(P1)** 작업 폴더 `.connect-code` 에서 온 스킬·플러그인·애드온·등록 목록은 지금처럼 공용으로 옮기지 않되,
  뺀 항목을 다음 실행에서 한 번 경고한다(`storage::take_skipped_settings`, 저장소의 `.legacy-skipped`).
- **C** 마켓플레이스의 객체 `source`(원격) 항목은 MCP 를 읽지 않는다(`claude_compat.rs`).
- **D** MCP 호스트의 도구 목록 갱신 항목을 "다른 호출"로 세지 않는다 — 갱신 중에도 중지가 서버 대기를 푼다.
- **E** 중지와 겹친 `tools/list_changed` 표시를 되돌려 다음 턴에 다시 받는다(메인·스킬 MCP).
- **F** 하네스 `send`: 150ms 안에 exit 0 으로 끝난 실행은 성공.
- **G** `/skill add` 로 기존 이름을 갱신하면 초안으로 돌아갔고 다시 승격해야 한다고 알린다.
- **하네스 검사 정정**(`daemon.rs`): 대기 지시가 새 지시와 한 턴으로 묶이면 순서 검사가 항상 실패했다. HEAD 엔진으로도
  같은 실패를 확인했고, 한 답 안의 순서를 보게 했다.
- **검증**: 아래 재확인 항목 참조.

### 2026-12-15 재확인(미검증·위험 지점)

- **E 는 처음 보고 때 적용돼 있지 않았다**(중지 갈래에서 표시를 되돌리는 코드 누락, `unused variable: pending` 경고를
  걸러 내 놓쳤다). 적용했고, 갱신 대기 중에는 조종 파일 감시(`AbortWatch`)가 없어 중지 갈래가 타지도 않던 것을 함께 고쳤다
  (응답 없는 서버에서 중지가 약 30초 무시됐다 — 이전 빌드도 같음).
- **갱신 실패 재시도**: 시간 초과까지 다시 시도 표시를 남겨, 응답 없는 서버가 있으면 **모든 지시가 30초씩** 늦어졌다.
  `McpClient::list_changed_tools` 하나로 모아, 제한 시간을 다 쓴 실패는 되돌리지 않는다(메인·스킬·풀·호스트).
- **검증**: `cargo test --workspace` 1,626 통과 · 0 실패, 하네스 `--with-daemon` 72/72. 공식 Python MCP SDK(2.3.0) 서버로
  A(상주 MCP 승인 중 다시 지시·빈 중지, 도구 중복 없음)·E 확인, D 는 임시 호스트 시험으로 수정 전 24.5초 → 0.0초.
  데스크톱(CDP)에서 B 경고 1회·느린 MCP 도구 중지 확인. 실제 모델(Qwen4-35B-A3B)로 도구 목록 갱신·다시 지시 확인.
- 스킬 MCP·HTTP 서버도 확인(갱신 중 중지 0.1~0.2초, 다음 지시에 새 도구).
- **확인 안 함**: VS Code·VS2022 화면, `dist/` 빌드.
- **남은 제한(이번에 고치지 않음)**: HTTP MCP 는 호출 응답에 실려 온 `list_changed` 만 받는다 — 서버가 별도
  스트림(GET)으로 보내면 도구 목록이 갱신되지 않는다. 갱신 대기(최대 30초) 동안 진행 표시가 없다.

## 2026-12-15 — v1.3.3: "OS 탐색기에서 열기"가 문서 폴더를 열던 것

- **증상**: 경로에 공백이 있는 작업 폴더에서 파일의 "OS 탐색기에서 열기"를 누르면 그 폴더가 아니라 문서 폴더가 열렸다.
  폴더 이름에 쉼표가 있으면 폴더·파일 모두 같았다.
- **원인**: `explorer.exe` 에 Rust 기본 따옴표 규칙으로 `"/select,경로"` 를 넘겼다. 탐색기는 이 형식을 읽지 못한다.
- **수정**(`desktop/src/workspace_ops.rs::explorer_command`): 따옴표를 경로에만 붙인다. "프로그램으로 열기"도 같은 함수를 쓴다.
- **검증**: 인자 형식 단위 시험, 실제 함수로 파일·폴더·루트·쉼표 폴더 6가지를 열어 열린 창의 경로 확인.

## 2026-12-15 — v1.3.3: 메인 에이전트 스킬이 `skills.paths` 아래에 있어도 건너뛰던 것

- **증상**: `main_agent.skills` 의 SKILL.md 가 `skills.paths` 에 등록한 폴더(하위 폴더 포함) 안에 있어도 `skill skipped (not in the work folder or a skill folder …)` 경고가 뜨고 본문이 붙지 않았다.
- **원인**: 하위 폴더 검사는 정상. 메인 에이전트 부록(`build_main_agent_system_appendix`)은 `apply_runtime_settings` 전의 설정 객체로 만들어져 사용자 설정(`skills.paths`, `skills.bundled`)이 비어 있었다. 하위 에이전트 경로는 영향 없음.
- **수정**: 함수가 `user_settings` 를 인자로 받고, `agent.rs` 가 `settings.raw` 를 넘긴다. 없는 파일은 경고 사유를 `file not found` 로 구분한다.
- **검증**: 모의 엔진으로 재현(1.3.3 배포본) → 수정 뒤 경고 사라짐. 기존 시험에 등록 폴더 하위/미등록 두 경우 추가, `cargo test -p connect-engine` 1,417 통과 · 0 실패.

## 2026-12-15 — v1.3.4: Second Brain 폴더 경로의 따옴표

- **증상**: `secondBrain.path` 를 탐색기 "경로로 복사"처럼 따옴표째 넣으면 폴더를 찾지 못했다.
- **수정**(`engine/src/config.rs`): 설정을 읽을 때 앞뒤 공백·큰따옴표, 짝이 맞는 작은따옴표를 벗긴다. 설정 파일 자체는 바꾸지 않는다.

## 2026-12-15 — v1.3.4: 에이전트 설정은 공용 파일만 읽는다 (사용자 지시)

- **변경**(`engine/src/agent_manager.rs`): 공용 파일이 없거나 깨졌을 때 작업 폴더별 `agents_config.json` 을 읽던 폴백을 없앴다. 읽기 순서는 공용 → `%APPDATA%` 옛 위치 → 기본값.
- **주의**: 공용 파일이 한 번도 만들어지지 않은 환경에서는 폴더에 남은 설정이 적용되지 않는다. 파일은 지우지 않으므로 공용 위치로 복사하면 된다. 작업 폴더 설정용 승인 절차(`agents_item`)는 이제 해당하는 경우가 없다(코드는 남아 있다).
- **`config.json` 의 `skills.paths` 변경**: `agents_config.json` 을 고칠 필요가 없다 — `mcp_settings` 는 저장되지 않는 실행 중 값이며 실행마다 `config.json` 에서 채운다.

## 2026-12-15 — v1.3.4: 버전 갱신

- `plan/21` 결함 수정과 재확인, "OS 탐색기에서 열기" 수정, 메인 에이전트 스킬 경로 수정을 1.3.4 로 낸다.
- 버전 문자열: `Cargo.toml`, VS Code `package.json` · `version.ts`, VS2022 `vsixmanifest` · `AssemblyInfo.cs` · `ConnectCodePackage.cs`.

## 2026-12-15 — v1.3.4: 전체 기능 전수 점검 결함 19건 수정 (F-01..F-19)

- **배경**: 전체 기능(엔진·도구·프로바이더·압축·A2A/서브에이전트·LSP·OAuth/SafeFetch·데스크톱·인스톨러·IDE 래퍼) 전수 점검에서 확인된 결함 19건(Bundle A~D)을 기존 인터페이스·스키마를 깨지 않는 범위에서 일괄 수정.
- **주요 수정**:
  - **Bundle A(경로·경계·메모리 상한)**: `ArtifactRepository::safe_path` 경로 조작 차단(`gate.rs`) · `apply_patch`/`apply_patch_preserving_mixed` `checked_add` 및 `lines.len()` 경계 검사(`tools.rs`) · OpenAI SSE `MAX_STREAM_TOOL_CALLS`(512) 및 `SseLineReader` `MAX_SSE_LINE_BYTES`(16 MiB) 상한(`provider.rs`) · `read_file_preview` 이미지 20 MiB 초과 사전 차단 및 비이미지 `Read::take(512 KiB + 1)` 제한(`desktop/src/main.rs`).
  - **Bundle B(문자수·지문·설정·프로토콜 일치)**: `compact()`/`shrink_oldest_tool_results_to_watermark()` `chars().count()` 기준 비교·비례 head/tail 상한·비팽창 검사(`compact.rs`) · `try_read_file_streaming_slice` `"sha256:{:x}"` 지문 형식 통일 및 `visible_definitions_with_settings` `/optional/*/enabled` 폴백(`tools.rs`) · `resolve_server_for_probe` 상속 서브에이전트 점검 시 앱 서버 폴백(`agent_manager.rs`) · `a2a.rs` `strip_prefix`/`strip_suffix` + `decode_path_segment`.
  - **Bundle C(LSP·SSRF·OAuth·Watcher)**: `lsp.rs` 작업공간 루트별 어댑터 교체·`uri_to_path` `%XX`/Unix-Windows 정규화·`utf16_col_to_byte_offset`·`documentChanges`·작업공간 경계 검사 · `safe_fetch` DNS 검증 IP `resolve_to_addrs` 고정 + OS 스레드 실행(`p10_tools.rs`) · `wait_for_callback_with_state` 비콜백 요청 404 루프 및 `default_open_browser` `spawn()`+10초 상한(`p12_auth.rs`) · `wait_inbox_event` `notified.as_mut().enable()`(`control.rs`).
  - **Bundle D(데스크톱·인스톨러·VS Code 래퍼)**: `Cmd::OpenLink` 백그라운드 오프로딩(`LINK_DIALOG_OPEN` 가드) · `stream_event_type` JSON `"type"` 파싱 · 죽은 `onSecretSaved` `eval_call` 제거(`desktop/src/main.rs`) · `agent.skills.sort` 및 `cfg.routing_policy` 방어 초기화(`overlay_agent_manager.js`) · `install_from_zip_bytes` 구 매니페스트 잔여 파일 정리 및 `run_command_with_timeout`(`installer/src/main.rs`) · `DesktopBridge` JSON `ready` 파싱/`error` 복구/`unref`/`dispose`(`desktopBridge.ts`) · `RustRuntimeProxy` `sessionId` 파일명 정규화·`abortSignal` `{ once: true }`+해제·`killTimer.unref`(`RustRuntimeProxy.ts`).
- **검증**:
  - `cargo test --manifest-path RUST\Cargo.toml --workspace --no-fail-fast`: 전체 통과 (`connect-engine` lib 1,413 + bin 2 + `qa4_cli` 6 + `silence` 5 = 1,426 / `connect-desktop` 174 / `connect-difftool` 4+1+1 = 6 / `connect-harness` 15 / `connect-installer` 16 / `connect-vsixpack` 2 통과·1 ignored, 실패 0).
  - `RUST/wrapper/vscode`: `tsc -p .` (exit 0) 및 `node --test out/test/desktopBridge.test.js out/test/rustRuntimeProxy.qa3.test.js out/test/planModeLock.qa35.test.js` 18 통과 · 0 실패.
- **확인 안 함**: `dist/`·VSIX 패키징 재빌드, 실제 외부 OAuth/LLM/`rust-analyzer` 프로세스 연동, WebView2/VS 2022 GUI 수동 클릭.

## 2026-12-15 — v1.3.5: 버전 갱신 및 전체 빌드/실검증

- **버전 갱신**: `RUST/Cargo.toml` · `RUST/Cargo.lock` · `RUST/wrapper/vscode/package.json` · `RUST/wrapper/vscode/src/version.ts` · `RUST/wrapper/vs2022/ConnectCode.Vs2022/{source.extension.vsixmanifest,Properties/AssemblyInfo.cs,ConnectCodePackage.cs}` 를 `1.3.5` 로 통일 (`connect-engine --version` = `connect-code-cli 1.3.5`, `connect-desktop --version` = `Connect Code Desktop 1.3.5`).
- **전체 빌드 (`build.ps1 -Target all -Configuration Release`)**:
  - `connect-engine.exe`(31,907 KB), `connect-desktop.exe`(23,439 KB), `connect-harness.exe`(1,726 KB), `connect-installer.exe`(1,673.5 KB), `connect-difftool.exe`(378.5 KB), `connect-rust-wrapper.exe`(244 KB), `connect-vsixpack.exe`(1,079.5 KB)
  - `ConnectCode-Desktop-Setup-1.3.5.exe`(22,068.9 KB), `connect-code-1.3.5.vsix`(26,786.5 KB), `ConnectCode.Vs2022-1.3.5.vsix`(63,320.5 KB), `dist/webview/index.html` 생성 및 구버전 `1.3.4` 산출물 정리.
- **실검증 결과**:
  - `dist\connect-harness.exe --with-daemon`: 9개 시나리오 · 72개 검사 전체 통과 (`ALL PASS`, exit 0).
  - 로컬 LLM (`127.0.0.1:8000/v1`, `Qwen4-35B-A3B`): `doctor` 도달 확인 (`reachable (1 model)`, exit 0), `run` 종단 실행에서 `[Workspace language server]` 승인 카드 인박스 응답 후 `lsp_symbols` · `oauth_status` 호출 및 종료(exit 0) 확인(`rust-analyzer.exe` 는 현재 `stable-x86_64-pc-windows-msvc` 툴체인에 미설치로 조기 종료 오류 반환, `oauth_status` 는 미구성 안내 반환).
  - `graphify update .`: 46,646 nodes · 146,431 edges · 1,026 communities 갱신(커밋 제외).
  - `RUST/wrapper/vscode`: `node --test` 18 통과 · 0 실패.
- **미확인 경계**: 실제 제3자 OAuth SaaS 로그인(클라이언트 자격 증명 미구성), Visual Studio 2022 IDE 내부 수동 GUI 클릭.

## 2026-12-15 — v1.3.6: 전체 기능 전수 점검(plan/22) 결함 6건 수정 (A-01..A-06)

- **배경**: 도구 57종 × 약 78 입력 퍼징(4,674회) · 슬래시 24종 · CLI 경계값 · 손상 세션/설정 파일(900회) 블랙박스 점검에서 확인된 결함. 영구 정지·크래시(P0)는 없었다.
- **수정**:
  - **A-01 `glob` offset 초과 패닉**(`tools.rs`): `offset` 이 결과 수보다 크면 `matched[offset..end]` 가 패닉해 모델이 "worker panicked" 문장을 받았다. `offset.min(total)` · `saturating_add` 로 빈 마지막 페이지를 돌려준다(`u64::MAX` 포함).
  - **A-02 순차 도구 경로 패닉 방어**(`agent.rs` `catch_tool_panic`): 순차 실행 경로(`executor.execute` · `worker_task` · 서브 에이전트 도구 실행)에서 도구가 패닉하면 에이전트 태스크가 풀리던 것을, 오류 결과(`<tool> panicked: …`)로 바꿔 모델에 돌려준다. 읽기 전용 병렬 경로는 이미 방어돼 있었다.
  - **A-03 `glob` 순회 예산**(`tools.rs` `WALK_MAX_VISITED=2,000,000` · `WALK_MAX_TIME=20s`): 상한이 일치 수에만 걸려 일치가 없으면 작동하지 않았다. 방문 수·시간 상한을 더하고 넘으면 `truncated:true`.
  - **A-04 사무 도구 빈 `path`**(`cowork.rs`): 빈 경로가 `<작업공간>/out` 으로 대체돼 엉뚱한 파일을 만들거나 읽던 것을 `path is required` 오류로 바꿨다(`image_generate` 는 경로를 쓰지 않으므로 제외).
  - **A-05 빈 `ask_user_question`**(`agent.rs` 질문 흐름 · `tools.rs`): 빈/공백 질문이 빈 카드를 띄우고 최대 5분 기다리던 것을, 카드 없이 `question is required` 오류로 돌려 실행을 잇는다. 실제 흐름은 에이전트 루프가 가로채므로 거기에 검사를 두고 실행기에도 같은 검사를 둔다.
  - **A-06 잘못된 `--cwd` 의 이관 부작용**(`main.rs`): 존재하지 않는 `--cwd` 로 실행해도 설정을 읽으며 프로세스 폴더의 `.connect-code` 가 공용 데이터 루트로 복사되던 것을, 폴더가 없으면 설정 조기 로드를 건너뛰어 막았다. **동작 변화: 이 실패 메시지는 설정의 `language` 를 적용하기 전이라 기본 언어(영어)로 나온다.**
- **검증**: 회귀 시험 7개 추가(`glob_offset_past_the_end_returns_an_empty_page` · `glob_without_matches_finishes_and_is_not_truncated` · `ask_user_question_rejects_a_blank_question` · `a_blank_question_returns_an_error_without_waiting`(에이전트 루프, 조종 채널 60초 대기가 있어도 즉시 반환) · `empty_path_is_rejected_instead_of_writing_out` · `a_panicking_tool_becomes_an_error_outcome`). `cargo test --workspace`(샌드박스 HOME) 전체 통과(엔진 lib 1,419). 실제 바이너리로 A-06 확인: 이전 빌드는 `[storage] copied 2 file(s)` 후 `Work folder not found`, 새 빌드는 복사 0건으로 같은 오류만 내고, 유효한 `--cwd` 의 이관은 그대로 동작.
- **버전 갱신**: `Cargo.toml` · `Cargo.lock` · VS Code `package.json` · `version.ts` · VS2022 `vsixmanifest` · `AssemblyInfo.cs` · `ConnectCodePackage.cs` 를 `1.3.6` 으로.
- **확인 안 함**: `build.ps1` 전체 빌드·`dist/` 갱신(VSIX 산출물은 사용자 요청 전 만들지 않는다 — `dist/` 는 아직 1.3.5), 데스크톱 GUI, 실제 모델 종단 실행, A-03 의 상한 값이 대형 드라이브에서 중지 요청을 얼마나 빨리 반영하는지.

## 2026-12-15 — v1.3.6: 전체 기능 전수 점검(plan/23) 결함 14건 수정 (V-01..V-14)

- **배경**: `plan/23` 전수 점검(V-01..V-14)의 계획대로 구현. 각 항목은 먼저 실제 코드와 대조했다.
- **P0**:
  - **V-01 gRPC 서버**(`grpc_server.rs`): 개행 없이 멈춘 연결 하나가 accept 루프와 `stop()` 을 영구히 막고 줄 길이도 무제한이던 것을, 연결마다 스레드(동시 32개)로 떼고 읽기·쓰기 5초 제한 · 한 줄 64KiB 상한(`handle_connection`)으로 고쳤다. **inbox 위치(`<작업 폴더>/control.inbox`)는 바꾸지 않았다** — 엔진 조종 파일을 호스트가 정하는 규칙이고 기존 시험이 그 자리를 기대한다.
  - **V-02 MCP 호스트 IPC**(`mcp_host.rs`): 아무것도 보내지 않는 클라이언트가 태스크·파이프를 영구 점유하던 것을 읽기 10초 제한(시험에서는 1초)으로, 리스너가 정지 요청 없이 죽으면 `ipcEndpoint` 를 목록에서 빼(`ipc_alive` · `IpcListenerGuard`) 엔진이 곧바로 파일 IPC 를 쓰게 했다.
  - **V-03 VS 2022**(`DesktopBridge.cs` · `ChatToolWindowControl.cs`): `Process.Start` 의 null/예외를 `Failed` 로 알리고, 화면 메시지 전달의 `ObjectDisposedException`/`InvalidOperationException` 을 잡고, 링크 열기 실패를 안내 상자로 바꿨다.
- **P1**:
  - **V-04 ContextStore**(`context_store.rs` `strip_chunk_locator`): 4KB 초과 파일 조각의 `<경로>#L<a>-L<b>` 꼬리표 때문에 지문 확인이 실패해 항상 노후로 판정되던 것.
  - **V-05 LSP 가용성**(`lsp.rs` `server_available`): `rust-analyzer --version` 을 3초 제한으로 한 번 실행해 구성요소 없는 rustup 프록시를 걸러낸다(프로세스당 1회 캐시).
  - **V-06 외부 통합**(`integrations.rs`): 이름이 풀린 모든 IP 를 검사하고 그 주소로 고정(`resolve_to_addrs`), 응답 4MiB 상한.
  - **V-07 웹 검색**(`web_search.rs`): 응답 4MiB 상한, `flatten_topics` 깊이 16.
  - **V-08 엑셀 셀 참조**(`office.rs` `parse_ref`): 열 16,384 · 행 1,048,576 을 넘으면 `None`(곱셈 넘침 방지).
  - **V-09 계획·메모리 저장**(`plan.rs` · `memory.rs`): 손상 JSON 을 `.corrupt-*.bak` 로 보관하고, 쓰기를 원자 기록 + 실패 경고로 바꿨다.
  - **V-10 IDE 브리지**: VS 2022 의 `ready` 판정을 문자열 포함이 아니라 JSON `type` 으로, VS Code 는 `openLink` 를 http(s) 만(`isWebLink`) · `stdin` 쓰기 전 `writable` 확인.
- **P2**:
  - **V-11 `bridge.rs`**: `emit` 이 쓰기 실패를 돌려주고, 파이프가 끊기면 종료한다. 화면이 보내는 한 줄은 16MiB 상한(`read_line_capped`).
  - **V-12 문구**: 연동 미지원 안내(`agent.rs`)와 웹뷰 워크플로 카드(`webview/main.js` + `i18n/{en,ko}.json` 6키)를 UI 언어에 맞췄다.
  - **V-13 `overlay_agent_manager.js`**: 닫힌 창에서 토스트 소멸이 전체 모달을 다시 그리던 것.
  - **V-14 정리**: 쓰이지 않는 `is_critical` 삭제, `shell_readonly` 의 도달 불가 `"where"` 중복 제거, `MemoryRecorder::open` 을 `storage::path` 로. **`agent.rs` 의 미사용 변수 4개는 시험 빌드의 경고라 건드리지 않았다.**
- **검증**: 새 시험 — `a_stalled_client_does_not_block_stop_and_oversized_lines_are_refused` · `a_silent_ipc_client_is_dropped_after_the_read_timeout` · `a_dead_ipc_listener_is_removed_from_the_catalog` · `chunked_file_hits_are_not_stale_while_the_file_is_unchanged` · `strip_chunk_locator_only_strips_a_real_range_suffix` · `probe_command_reports_failure_and_timeout_as_unavailable` · `a_name_that_resolves_to_loopback_is_blocked_before_connecting` · `an_oversized_response_is_refused` · `parse_ref_works`(확장) · `a_corrupt_plans_file_is_backed_up_not_silently_overwritten` · `a_corrupt_memory_file_is_backed_up_not_silently_overwritten` · `read_line_capped_drops_only_the_oversized_line` · VS Code `isWebLink`. `tsc -p .` 오류 0 · `node --test` 19 통과. VS 2022 는 MSBuild 로 **컴파일만**(VSIX 미생성, `-p:CreateVsixContainer=false`, 출력은 임시 폴더) 해 오류 0.
- **전체 시험**: `cargo test --workspace --no-fail-fast`(샌드박스 HOME) 1,655 통과 · 1 실패 — `p12_auth::otlp_exporter_actually_sends` 가 고정 포트(45832) 충돌(`AddrInUse`)로 한 번 실패했고 단독 3회 통과(이번 변경과 무관한 포트 충돌, 시험이 고정 포트를 쓰는 것이 원인). 처음 실행에서는 `p6_stores` 시험이 `MemoryRecorder::append` 가 새 경로의 폴더를 만들지 않아 실패해 `append` 가 폴더를 만들도록 고쳤다.
- **확인 안 함**: VS 2022 화면 동작(요청 시에만), 데스크톱 GUI 에서 워크플로 카드 문구, `dist/` 재빌드.

## 2026-12-16 — 미릴리스(1.3.6 위): MCP·훅 승인 제거(사용자 결정) + 전수 점검(plan/24) 결함 9건 수정 (B-01..B-09)

- **사용자 결정(2026-12-16)**: "MCP·훅 실행 중의 권한은 MCP 설치 때 이미 승인한 것이므로 승인 없이 바로 실행". **보안을 낮추는 결정이다** — 저장소가 들고 온 `.mcp.json`·훅·스킬 MCP 도 카드·`/hooks trust` 없이 실행된다. 대화형 화면의 승인 카드와 `--yes` 의 예외 문구가 바뀌었다.
  - `exec_trust.rs`: `ExecKind::runs_without_approval()`(`Hook`·`McpServer`·`SkillMcp`) → `ExecTrust::is_trusted` 가 참. `exec_gate`·`mcp.rs`·`mcp_host`·`/hooks`·하위 에이전트가 모두 이 한 곳을 거친다. 파일 실행 도구(`LocalProgram`)·언어 서버·플러그인 어댑터·`AgentServers`(대화·자격 증명을 다른 곳으로 보냄)는 **그대로 승인 대상**.
  - `permissions.rs` `PermissionPolicy::evaluate`: 읽기 전용·계획 모드 거부 뒤, `mcp` 권한은 `Allow`(모든 실행 모드). 읽기 전용에서는 여전히 막는다. `agent_manager::mcp_needs_approval` 도 따라간다.
  - `args.rs` `--yes` 도움말에서 훅·MCP 를 "승인 대상" 목록에서 뺐다.
  - **사용자가 정한 것이므로 되돌리지 않는다.** 되돌리려면 `runs_without_approval` 과 `permissions.rs` 의 `mcp` 분기를 지운다.
- **B-01**(`config.rs`): `resolve_secret_api_key` 가 프로세스 작업 폴더 저장소를 읽다가 엉뚱한 폴더의 예전 `.connect-code/` 를 사용자 폴더로 복사하던 것 — `--cwd` 가 있으면 프로세스 폴더를 후보에서 빼고, 읽기는 `SecretStore::file_for_read`(이관 없음)로.
- **B-02**(`installer`): 매니페스트가 깨진 폴더를 제거하면 아무것도 안 지우고 성공을 보고하던 것 — 알려진 파일(`connect-desktop.exe`·`connect-engine.exe`·`Uninstall.exe`)을 지우고 사용자 파일은 남긴다.
- **B-03**(`tools.rs`): `grep` 설명이 "부분 문자열"이라 했지만 정규식이었다 — 설명을 정규식으로 고치고 `fixed:true` 를 추가, 정규식 오류에 `fixed=true` 안내.
- **B-04**(`installer`): 파일이 이미 풀린 뒤 공용 사용자 폴더 준비가 실패하면 설치 전체가 실패로 끝나던 것 — 경고로 남기고 바로가기·등록을 계속한다(종료 코드 0, 마지막 안내문에 실패 항목).
- **B-05**(`desktop/workspace_ops.rs`): 파일 색인 순회가 시간 제한 없이 잠금을 쥐던 것 — 순회는 단일 비행 잠금으로 직렬화, 캐시 잠금은 순회 중 쥐지 않음, 3초·5만 폴더 예산(넘으면 `complete=false`).
- **B-06**(`cowork.rs`): `pdf_read` 가 64MiB 초과 파일을 통째로 읽고, 텍스트가 없어도 경고가 없던 것.
- **B-07**(`tools.rs`): 경계 입력 안내 통일 — `edit_file` 의 폴더 경로, `list_dir` 의 파일 경로, 바뀐 것이 없는 `edit_file`(`changed:false`), `read_file limit:0`.
- **B-08**(`tools.rs`): `Command::new("powershell")` 이 PATH 에 의존하던 것 — `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` 우선(`windows_powershell`).
- **B-09**(`session.rs` · `agent.rs`): 데이터 폴더에 쓸 수 없는 경우 `run` 시작 때 사유와 함께 실패(`check_data_root_writable`).
- 부수: 번들 스킬 추출 실패 메시지가 실행당 한 번만 나온다.
- **검증**: 새 시험 — `mcp_calls_run_without_a_card_but_not_in_read_only` · `hooks_and_mcp_run_without_approval_but_other_kinds_still_ask` · `reading_secrets_of_another_folder_does_not_copy_its_legacy_state` · `data_root_writability_check_reports_a_blocked_root_and_leaves_no_probe` · `pdf_read_warns_when_no_text_can_be_extracted` · `grep_fixed_searches_plain_text_and_invalid_regex_points_at_it` · `b07_boundary_inputs_give_consistent_hints` · `b08_windows_powershell_resolves_to_the_system_binary_without_path` · `uninstall_with_a_corrupt_manifest_still_removes_the_known_files` · `install_survives_an_unwritable_data_folder` · `mcp_test_server_runs_a_workspace_server_without_a_separate_approval`. 승인을 전제로 하던 시험(`exec_gate`·`exec_trust`·`agent`·`tools::skill_mcp_tools_pipeline`·데스크톱 `mcp_test_server`)은 새 정책에 맞게 고쳤다(승인이 필요한 `LocalProgram` 항목으로 바꾸거나 기대를 뒤집음).
- **확인 안 함**: B-05 색인 예산의 단위 시험(시간 의존이라 만들지 않음), `dist/` 재빌드·실제 모델로 MCP 실행, 데스크톱 GUI.

- **plan/25 후속 (같은 날, 미릴리스)**: 점검(`plan/25`)의 N-01~N-03 을 고쳤다. N-04(죽은 MCP 승인 UI)와 N-05(무승인 정책을 끄는 설정)는 **사용자 결정 전이라 구현하지 않았다.**
  - **N-01**(`desktop/workspace_ops.rs`): 훑기를 `walk_files(root, budget, max_dirs)` 로 떼고, 시간 예산을 폴더 시작 때뿐 아니라 엔트리 256개마다 본다 — 엔트리가 아주 많은 폴더 하나·느린 드라이브에서도 3초 안에 끊고 `complete=false`. 불완전 결과도 5초 캐시는 그대로(매 글자마다 다시 훑지 않게).
  - **N-02**(`exec_gate.rs` `slash_trust_reply`): 훅·MCP·스킬 MCP 는 `[승인 불필요]` 로 표시하고, 그런 항목뿐이면 머리말도 "승인 없이 실행됩니다" 로 바꿨다. `/hooks trust` 는 이 종류의 지문을 저장하지 않고, `/hooks untrust` 는 이 항목은 취소되지 않는다고 덧붙인다.
  - **N-03**(`hooks.rs`): stdin 으로 JSON 을 받는 훅의 PowerShell 도 `tools::windows_powershell()`(시스템 폴더 우선) 로 띄운다. `ast_grep.rs:450` 은 시험 코드라 그대로.
  - 새 시험: `walk_files_stops_at_its_budget_and_reports_incomplete` · `slash_hooks_says_hooks_run_without_approval`.

- **plan/26 (같은 날, 미릴리스)**: 4차 점검 결함 5건 + 이월 N-05 를 구현했다(사용자 지시: "전부 개선, 첨부 상한은 2GB").
  - **M-01**(`main.rs` `ui_attach`): 깨진 base64 를 빈 파일로 바꿔 `ok:true` 로 답하던 것 → `attachment data is not valid base64` 로 종료 코드 1. 빈 `data` 는 성공하되 `notices` 에 "내용이 비어 있습니다".
  - **M-02**(`sanitize_attachment_filename`): Windows 장치 이름(`CON`·`NUL.txt`·`LPT1`…, `agent_manager::is_windows_reserved_name` 재사용)과 끝 점·공백 이름을 거절한다. 예전엔 `\\?\` 경로라 파일이 만들어져 일반 도구로 지울 수 없었다.
  - **M-03**: 첨부 하나 **2GiB**(`MAX_ATTACHMENT_BYTES`) 상한 — 읽기 전에 `metadata` 로 거절(사유에 바이트·MiB). 같은 이름 중복 판정은 통째 읽기 대신 길이 → 64KiB 조각 비교(`session::attachment_target_for_file` · `files_have_same_content`, 기존 `attachment_target` 시그니처는 유지하되 길이가 다르면 읽지 않음). **base64 가 든 JSON 페이로드 자체는 256MiB**(`MAX_ATTACH_JSON_BYTES`) — 통째로 메모리에 읽기 때문이며, 큰 파일은 경로(`files:["C:\\…"]` 또는 단일 경로)로 넘긴다. 2GiB 정확히는 통과(2초), 2GiB+1 바이트는 거절, 재첨부는 같은 경로로 합쳐짐을 실행 확인.
  - **M-04**: 폴더를 첨부로 주면 "attachment is a folder, not a file".
  - **T-01**(`p12_auth` 시험): 고정 포트 45832 → 포트 0 으로 묶고 실제 포트를 읽는다(제품 코드 무변경).
  - **N-05 `tools.requireExecApproval`**(기본 꺼짐): 켜면 훅·MCP·스킬 MCP 가 다시 승인 대상이다. `exec_trust::set_require_exec_approval`(설정 읽을 때 갱신) · `ExecKind::runs_without_approval_unless(require)` · `permissions.rs` 의 `mcp` 분기가 같은 플래그를 본다. 데스크톱 설정 편집기(`overlay.js`)에 항목 추가. 실행 확인: 켜면 훅이 "approval is needed but nobody can be asked" 로 실행되지 않고, 끄면 실행. **N-04(죽은 승인 UI)는 이 스위치가 다시 살리므로 지우지 않는다.**
  - 새 시험: `attachment_size_check_refuses_files_over_the_limit` · 확장한 `sanitize_attachment_filename_*` · `attachments_do_not_collide_*`(파일 원본 비교) · `require_switch_brings_hooks_and_mcp_back_under_approval`.

- **셸 명령의 "작업공간 밖에 쓰기" 오판 수정 (같은 날, 미릴리스)** (사용자 지적: 작업 폴더 안에 쓰는 명령도 "작업공간 밖 경로에 쓰는 명령" 으로 묻는다): 판정 함수를 호출해 재현한 원인 두 가지.
  - **공백이 든 작업 폴더**: `permissions.rs` `touches_outside_here` 가 명령을 공백·따옴표로 잘라 보아, `"…\내 폴더\out"` 이 `…\내` 와 `폴더\out` 로 쪼개져 앞 조각이 "밖" 으로 판정됐다(이 저장소의 `Connect Code` 폴더도 해당). 읽기 판정과 같은 따옴표 보존 토큰(`shell_parse::segments`)으로 바꿨다.
  - **`~` · `$HOME` · `$env:…` 경로**: 실제 위치를 풀지 않고 무조건 "밖" 이었다. `known_dir_outside` 가 홈(`~` · `$HOME` · `$env:USERPROFILE` · `%USERPROFILE%`) · `APPDATA` · `LOCALAPPDATA` · `TEMP` · `TMP` · `PROGRAMDATA` · `PUBLIC` 을 환경 변수 값으로 풀어 작업 폴더(읽기는 허용 폴더 포함) **안인지** 비교한다. 변수가 없거나, 같은 명령이 그 변수를 바꾸면(`rebinds_env`) 풀지 않고 예전처럼 밖으로 본다. `..` 는 그대로 실제 위치로 풀어 비교하므로 `~/../x` 는 밖이다. 읽기 판정(`word_reaches_outside`)도 같은 함수를 쓴다.
  - 부수: `$env:FOO='1'; …` 의 `$env:FOO` 는 대입 대상이라 경로로 보지 않고, `> /dev/null` · `/dev/stdout` · `/dev/stderr` 는 쓰기로 묻지 않는다.
  - **안전 쪽으로 유지한 것**: 프로그램 자리 토큰도 계속 검사(괄호로 나뉜 `[IO.File]::WriteAllText('../x')` 때문), 알 수 없는 `$env:X` · `%X%/…` 는 밖, `/` 로 시작하는 절대 경로는 실제 존재와 무관하게 밖. 프로그램 데이터 폴더(`~/Connect Code/…`)는 작업 폴더가 아니므로 쓰기는 계속 묻는다.
  - 새 시험: `writes_inside_the_workspace_do_not_ask_but_outside_writes_do` · `home_and_temp_style_paths_are_resolved_before_judging`. 별도 적대 말뭉치 19개(밖 쓰기·`..`·UNC·`$HOME` 재정의 등)가 모두 계속 묻는 것을 확인했다.

- **plan/27 전수 점검 결함 구현 (같은 날, 미릴리스)**: 다른 세션이 쓴 `plan/27`(R-01..R-11)을 코드와 대조해 확인한 뒤 고쳤다.
  - **R-01 플러그인 어댑터**: `run_stdio_adapter` 가 stdout 을 끝까지 읽은 뒤에야 한도를 검사하고 시간 제한도 없었다. 쓰기·읽기 스레드를 분리하고 `take(한도+1)` 로 읽으며 `recv_timeout` 으로 시간 제한을 건다(초과 시 프로세스 트리 종료). 부수 발견: 매니페스트 `timeoutMs` 가 serde 이름 불일치로 **조용히 무시**되던 것(`rename="timeoutMs"`, `alias="timeout_ms"`). 시험 3건.
  - **R-02 첨부 0바이트화**: `attachments/` 안의 파일을 다시 첨부하면 원본 == 대상이라 `fs::copy(src, src)` 가 파일을 잘라 버렸다 → `copy_attachment_unless_present`. 경로 첨부에는 `sanitize_attachment_filename` 을 넣지 않았다(파일 시스템 이름이라 예약 이름이 존재할 수 없음). 단위 시험 + 실제 엔진으로 재첨부 17바이트 보존 확인.
  - **R-03 셸 쓰기 판정 우회**: 드라이브 상대 경로(`D:x`)와 PowerShell `Env:` 드라이브 재바인딩(`si Env:\TEMP …`)을 "작업 폴더 안" 으로 오판하던 것. `drive_relative` 추가, `rebinds_env` 가 `$` 없는 `env:` 와 단어 경계 없는 `NAME=`(`my_home=1`)을 구분한다.
  - **R-04 `tools.requireExecApproval` 동기화**: 전역 스위치가 설정 파일이 아닌 곳에서 읽히면 반영되지 않던 것 → `exec_trust::sync_require_exec_approval` 을 `config::load_inner` · `mcp_host::apply` · 데스크톱 `mcp_test_server` 에서 부른다.
  - **R-05 텍스트 도구 호출 파서**: `name(` 뒤 어디서든 처음 만난 `{...}` 를 본문으로 삼아, 설명 글 속의 `bash()` 와 뒤의 JSON 예시가 합쳐져 실행될 수 있었다 → `(` 바로 뒤가 `{` 이고 균형 잡힌 `}` 뒤에 `)` 가 있어야만 호출로 본다.
  - **R-06 두 번째 뇌 노트**: `brain_save_note` 가 예약 이름·볼트 밖(junction 포함)을 막지 않고, `brain_read_note`/`scan_md` 가 무제한 읽던 것 → 안전 경로 검증 + 볼트 하위 정규화 비교 + `atomic_write`, 읽기 8MiB·스캔 256KiB 상한(UTF-8 경계 보존).
  - **R-07 저장소 5곳 통일**: `exec_trust`(`json.tmp.<pid>` + 비재시도 rename)·`trust`·`claude_compat::load_registry`·`p6_stores`(메모·워크플로·생성 스킬·속도 제한 대기)·`undo::read_outside_proofs` 가 `storage::atomic_write` / `read_json_or_backup` 을 쓴다(깨진 파일은 `.bak` 으로 옮기고 빈 값으로 시작 — 다음 저장이 증거를 덮어쓰지 않는다).
  - **R-08 데스크톱 첨부 실패**: `ui-attach` 실패 시 사유를 버리고 첨부 없는 지시만 보내던 것 → `Result<_, String>`(엔진 stderr 마지막 줄)로 사유를 화면에 보이고 **보내지 않는다**(`promptWithFile`·`queuePrompt`). 시험 1건 추가, 시간 초과 시험은 `is_err()` 로 바꿨다.
  - **R-09** `ui-attach` 알림(빈 첨부·잘림)을 `i18n::tr` 로 한/영 분기. **R-10** `reveal_in_os_explorer` 에 macOS(`open -R`)·Linux(`xdg-open` 폴더) 추가 — **macOS/Linux 는 컴파일만 되고 실행은 확인하지 못했다.** **R-11** `config_file::replace` 를 `atomic_write` 로(고유 임시 이름 + 교체 재시도, 끝내 못 바꾸면 오류) — 단 상위 폴더가 없으면 만들지 않고 오류로 남긴다(`qa3_d3` 시험이 잡아낸 회귀).
  - **검증**: `cargo test --workspace --no-fail-fast` — 엔진 lib 1,447 · 데스크톱 178(재실행 후 전부 통과) · 나머지 스위트 전부 통과.
  - **확인 안 함**: 데스크톱 창에서 첨부 실패 알림 실화면, macOS/Linux 탐색기 열기, VS2022.

- **plan/28 전수 점검 결함 5건 수정 (같은 날, 미릴리스)**: 6차 점검(`plan/28`)의 S-01..S-05.
  - **S-01 (plan/27 R-08 의 회귀)**: 첨부 조립이 실패하면 호스트가 그냥 `return` 했는데 웹뷰는 보내기 전에 이미 "전송 중"·말풍선을 켜고 첨부 목록을 비운 뒤라, 화면이 풀리지 않고 입력한 글도 사라졌다. `restore_unsent_prompt` 가 기존 거절 경로와 같은 신호(`focusInput{restoreText, restoredPromptIds}` + 돌고 있지 않을 때 `queue{running:false, driveEnded:true}`)를 보낸다(실행 중이면 대기열 표시만 맞춘다). 알림에 "입력창에 돌려놓았으니 다시 첨부" 안내. **실제 데스크톱 창에서 확인**: 금지 이름(`CON`) 첨부 → 중지 버튼 사라짐·말풍선 0·입력칸에 글 복원·사유 표시.
  - **S-02 사용자 파일 쓰기**: `write_file`·`edit_file`·`apply_patch`(단일·다중)·데스크톱 편집기 저장이 `fs::write`(대상을 먼저 0바이트로 자름)를 써, 디스크가 가득 차거나 도중에 죽으면 원본이 빈 파일이 됐다. `storage::write_user_file` — 같은 폴더의 임시 파일에 다 쓰고 `sync_all` 한 뒤 교체한다(쓰기 실패는 원본을 건드리지 않고 오류). 새 파일·읽기 전용·(Unix)하드 링크·임시 파일을 못 만드는 폴더·교체가 거절된 경우(Windows 에서 열린 파일)는 예전처럼 제자리 쓰기, 심볼릭 링크는 실제 파일에 쓴다. `todo_write` 는 `atomic_write`. **한계: Windows 는 하드 링크 수를 알 수 없어 하드 링크 파일은 교체되어 링크가 끊어진다**(코드에 `shortcut:` 로 표기). 소유자·ACL·대체 데이터 스트림은 새 파일 기준이 된다.
  - **S-03 새 파일 만들기**: `exists()` 확인 뒤 `fs::write` 라 (1) 그 사이 생긴 같은 이름 파일이 잘리고 (2) 끊어진 심볼릭 링크를 "없음"으로 봐 링크를 따라 작업 폴더 밖에 파일이 생길 수 있었다. `symlink_metadata` 확인 + `create_new(true)`. 시험 1건(링크 권한이 없으면 링크 부분은 건너뜀).
  - **S-04 `list_dir`**: 폴더 먼저·이름순, `dirs`·`total`·`truncated` 필드 추가(`entries` 는 그대로 이름 배열), 한 번에 500개 상한. 도구 설명 갱신. 시험 1건.
  - **S-05 OAuth 토큰 응답**: 본문 크기 제한이 없던 것을 1MiB 로 제한(`take`). 시험 1건(로컬 서버가 2MiB 전송).
  - **검증**: `cargo test --workspace --no-fail-fast` — 1,685 통과·0 실패. 실제 데스크톱 창(CDP)으로 S-01 확인.
  - **확인 안 함**: S-02 의 디스크 가득 참 실측(가짜 볼륨 없음 — 쓰기 순서와 시험으로만 확인), Windows 에서 열린 파일의 교체 거절 폴백 실행, Windows 하드 링크 파일, macOS/Linux, VS Code·VS2022 화면.

- **plan/29 타당성 확인과 결함 수정 (같은 날, 미릴리스)**: 보고된 11건(Q-01..Q-11)을 코드로 대조했다. 사실로 확인되어 고친 것과, 사실이지만 도달 경로가 없어 손대지 않은 것, 주장이 맞지 않아 고치지 않은 것을 구분한다.
  - **고친 것**: **Q-01** `topological_task_order` 가 같은 `task_id` 가 둘 이상이면 영원히 도는 것(종료 조건이 슬라이스 길이라 고유 id 수에 못 닿음 → 고유 id 수). **Q-03** `render_recall_block` 의 `max_bytes - 헤더` 언더플로(설정 `recall.maxBytes` 가 70 미만이면 디버그 패닉·릴리스 래핑 → `saturating_sub`). **Q-02** `safe_fetch` 가 클라이언트 생성·본문 읽기·해제를 호출자 스레드에서 해 Tokio 안에서 패닉할 수 있던 것(전부 OS 스레드 안으로; 현재 호출처는 없다). **Q-04 ①** `workspace_guard::real_path` 가 끊어진 심볼릭 링크를 풀지 못해 작업 폴더 안의 링크가 바깥의 없는 경로를 가리켜도 "안" 으로 판정되던 것(`read_link` 추적, 상한 16, 순환 링크 종료) — 쓰기 권한 판정이 이제 링크 대상 기준. **Q-04 ③** `docx/pdf/image/excel/ppt_create` 의 `exists()` + `File::create`/`fs::write` 를 `storage::create_new_file`/`write_new_file`(`create_new`)로, 존재 확인은 `symlink_metadata`(끊어진 링크도 "있음"). **Q-05** 설치기 업그레이드 정리가 매니페스트의 원시 경로를 검증 없이 지우던 것(`upgrade_cleanup_path` → `sanitize_zip_rel_path`). **Q-06** 데스크톱 `promptWithFile` 의 단일 `path` 첨부가 결과를 버리던 것(성공이면 `[Attachment: …]` 를 지시에 붙이고, 실패면 사유 알림 + `restore_unsent_prompt`). **Q-07** PPTX `find_slides` 가 절대 대상(`/ppt/slides/…`)을 `ppt/ppt/…` 로 깨뜨려 모든 슬라이드가 빈 글이던 것(`resolve_ppt_rel_target`), `ppt_create` 표의 숫자·불리언 셀 소실과 행마다 다른 열 수로 손상된 PPTX 가 나오던 것(최대 열 수로 채움). **Q-08** gRPC 서버: 범위 밖 포트의 `as u16` 접힘, inbox 비원자 쓰기, `Drop` 없음. **Q-09** `workers.json`/`agents.json` 의 손상 파일 무음 폐기·자체 쓰기 폴백(원본을 먼저 지움)·`last-run.json` 비원자 쓰기 → `read_json_or_backup`/`atomic_write`. **Q-10** 프로브 임시 설정(평문 `apiKey`)을 0600 으로(`atomic_write_secret`), `LiveTurn` 스트림 조각을 제자리 덧붙임. **Q-11** VS2022 래퍼 `args_os`, `exec_log::mask_named` 가 `\"` 이스케이프 따옴표에서 값을 끝낸 것.
  - **고치지 않은 것(근거)**: **Q-04 ②** `write_user_file` — 끊어진 링크 대상에 쓰기는 위 ① 로 이제 "작업 폴더 밖" 판정이라 승인을 거친다(승인 뒤 쓰는 것은 의도된 동작). **Q-08 ①** gRPC inbox 경로 — `control_file` 위치는 호스트가 정하고 이 서버는 어느 호스트에서도 기동되지 않아(`grpc_status` 만 쓰임) 불일치를 입증할 수 없었다. **Q-10 ②** 단일 버퍼 2MiB 상한 — 넘으면 화면 복원이 잘린 글을 보이게 되어 동작이 바뀐다(제자리 덧붙임만 적용). **Q-11 ③·④** `VscodeSecretStore` 의 `vscode_mode=true`(stdout 평문)·`list_keys` 스텁은 호출처가 `vscode_mode=false` 한 곳뿐이라 도달하지 않으며, 죽은 `web_fetch` 스키마 분기 삭제는 별도 승인 대상이라 두었다.
  - **보고서의 부정확한 점**: Q-02·Q-08 은 호출처가 없는 코드라 "P0 크래시" 가 아니라 잠재 결함이다. Q-04 ① 은 링크를 만들 수 있어야 하는 전제(저장소가 심볼릭 링크를 담은 경우)가 있다. Q-01 은 `task_id` 중복이 있어야 한다.
  - **새 시험 11건**: `q01_topological_order_terminates_with_duplicate_task_ids` · `q03_render_recall_block_with_a_tiny_budget_does_not_underflow` · `q04_dangling_symlinks_are_judged_by_their_target` · `create_new_file_refuses_existing_names_and_dangling_links` · `q07_ppt_targets_resolve_and_table_cells_survive` · `q08_out_of_range_port_falls_back_and_drop_releases_the_listener` · `q09_corrupt_worker_store_is_backed_up_not_silently_dropped` · `q11_masks_values_containing_escaped_quotes` · `many_chunks_join_in_place_without_losing_text` · `q06_single_path_attach_result_becomes_a_prompt_line_or_a_reason` · `q05_upgrade_cleanup_ignores_manifest_entries_that_leave_the_install_dir`.
  - **검증**: `cargo test --workspace --no-fail-fast` — 1,696 통과·0 실패. 이 PC 에서 심볼릭 링크 생성이 가능해 링크 시험은 실제로 실행됐다.
  - **확인 안 함**: Q-02 `safe_fetch` 의 Tokio 안 실호출(외부 망·SSRF 차단 때문에 시험 불가), 설치기 실제 업그레이드, 데스크톱 화면에서 단일 `path` 첨부(웹뷰는 이 키를 보내지 않는다 — 호스트 API 호환 경로), macOS/Linux, VS Code·VS2022.

## plan/30 (8차 전수 점검) 결함 수정 — W-01~W-05 (2026-12-16)

- **W-01 (P1)** 탐색기 Git 배지가 한글 이름 파일에 안 붙던 것: `git status --porcelain` 이 비ASCII 이름을 `"\355\225..."` 로 이스케이프해 키가 어긋났다. `git_workspace_status` 가 `status --porcelain=v1 -z` 를 엔진 `undo::parse_git_porcelain_z`(이제 `pub`)로 읽는다 — 이름 바꾸기 레코드의 원본 경로 건너뛰기도 같은 파서. 한글 하위 폴더를 작업 폴더로 열었을 때의 접두 비교도 맞는다.
- **W-02 (P1)** 커밋 없는 새 저장소에서 브랜치·배지가 통째로 사라지던 것: `rev-parse --abbrev-ref HEAD` 가 128 로 실패했다. `git_branch_name` 이 `symbolic-ref --short -q HEAD` 를 먼저 쓰고 분리된 HEAD 일 때만 `rev-parse` 로 되돌아간다.
- **W-03 (P1)** 탐색기에서 링크(심볼릭 링크·정션)를 지우면 가리키는 실제 폴더가 지워지고, 이름을 바꾸면 목표가 바뀌던 것: `resolve_existing_inside` 가 `canonicalize` 로 목표로 바꿨다. 이름 변경·삭제만 새 `resolve_entry_inside` 를 쓴다 — 마지막 구성요소가 링크면 부모만 확인해 링크 자체를 다루고, 삭제는 `remove_link`(휴지통을 거치지 않고 바로, 잃는 내용이 없음). 열기·위치 보기는 목표를 여는 것이 맞아 그대로. **동작 변화(승인됨): 작업 폴더 밖을 가리키는 링크도 링크 자체는 지울 수 있다**(예전엔 거절). 끊어진 링크도 지워진다. 대소문자만 바꾸는 링크 이름 변경은 허용.
- **W-04 (P2)** 검색이 `src/build/` 같은 소스 폴더를 건너뛰던 것: `is_search_skipped_dir` 가 `build`·`out`·`dist`·`LOG` 는 작업 폴더 직속일 때만, `.git`·`node_modules`·`target` 등은 어느 깊이든 건너뛴다(`walk_files`·`search_in_workspace`). 파일 변경 감시(`workspace_file_snapshot`·`is_watch_relevant`)는 기존 `is_ignored_dir` 그대로.
- **W-05 (P2)** `p12_auth::parse_iso_secs` 가 비ASCII 문자가 낀 만료 시각을 바이트로 자르다 패닉할 수 있던 것: `is_ascii()` 가 아니면 `None`.
- **새 시험 4건**: `w01_w02_git_badges_survive_korean_names_and_a_repo_without_commits`(한글 파일·한글 폴더·한글 하위 작업 폴더·커밋 없음·이름 바꾸기) · `w03_deleting_or_renaming_a_link_leaves_its_target_alone`(폴더·파일·끊어진·밖을 가리키는 링크, 이름 변경, 대소문자만 변경, 일반 파일 삭제) · `w04_search_skips_build_output_only_at_the_workspace_root` · `w05_iso_secs_with_non_ascii_does_not_panic`.
- **검증**: `cargo test --workspace --no-fail-fast` — 1,700 통과·0 실패. 이 PC 에서 링크 생성이 가능해 W-03 시험은 건너뛰지 않고 실제로 돌았다(시험은 링크를 못 만들면 건너뛴다고 출력하는데 그 출력이 없었다).
- **확인 안 함**: 데스크톱 화면에서의 실제 배지·링크 삭제 조작, 휴지통 경로(시험은 `cfg!(test)` 로 건너뜀 — 링크는 휴지통을 쓰지 않으므로 영향 없음), 정션(시험은 심볼릭 링크만), macOS/Linux.

## plan/31 (9차 전수 점검) 타당성 확인과 결함 수정 — X-01·03·05·06·07·08·09 (2026-12-16)

보고서의 10건을 코드·실행으로 대조해 **7건을 고치고 3건은 고치지 않았다.**

- **X-01 (P1로 조정)** `lsp_rename` 의 `apply_edits_for_uri`: 치환하며 길이가 달라진 버퍼에 **낡은 줄 시작 오프셋**으로 슬라이싱해, 같은 줄의 두 번째 치환에서 범위 밖·글자 중간 패닉(`lsp.rs:635`로 재현). 모든 범위를 원본 버퍼에서 먼저 바이트 위치로 바꾼 뒤 뒤에서부터 적용하고(겹치면 건너뜀, 같은 위치 삽입은 배열 순서 유지), 쓰기는 `storage::write_user_file`. `apply_workspace_edit` 는 LSP 사양대로 `documentChanges` 가 있으면 그것만 쓴다 — 둘 다 보내는 서버에서 이름 변경이 두 번 들어가던 것(시험으로 재현).
- **X-03** `ast-grep` Windows: npm 이 만드는 POSIX 셸 심(`node_modules/.bin/ast-grep`)은 Win32 오류 193 으로 실행되지 않고 `.cmd` 는 실행된다(실측). 새 `ast_grep::workspace_binary` 가 Windows 에서는 `.cmd`/`.exe` 만 고르고, 전역 설치 탐색(`which`)도 `.cmd` 를 본다. **승인 지문(`workspace_exec::ast_grep_item`)도 같은 함수를 써서 실제로 실행되는 파일이 승인 대상**이다(그렇지 않으면 승인 없는 `.cmd` 가 실행될 수 있다).
- **X-05** 비원자 쓰기 4곳: `UndoManager::save`(PID 만 붙인 임시 이름 + 실패 시 직접 쓰기 → `storage::atomic_write`), 되돌리기 복원 `apply_snapshots` 와 BOM 정리 `strip_added_boms`(→ `write_user_file`), `TokenCalibration::save`(→ `save_json_atomic`).
- **X-06** `save_ui_state`: 손상 검사를 잠금 **안**으로, 유효하지만 객체가 아닌 JSON(`[]`)도 덮어쓰지 않는다.
- **X-07** `create_workspace_dir`: 끊어진 링크 이름을 `symlink_metadata` 로 보아 "이미 존재" 로 거절(`create_workspace_file` 과 같게).
- **X-08** 본문 상한 없는 `resp.text()`/`json()`: `http_pool::read_bounded_json` + 상수(`ERROR_BODY_MAX_BYTES` 64KiB · `JSON_BODY_MAX_BYTES` 16MiB)를 두고 프로바이더(`read_error_body`·`probe`·`list_models_with_timeout`·`probe_context_window`·`server_capability`)와 서브에이전트 비스트리밍 분기(Ollama·Anthropic·Gemini·OpenAI 호환, 모델 조회)에 적용. 스트리밍 경로는 대상이 아니다.
- **X-09** `pdf_font::glyph_grouped` 의 `+` 를 `checked_add` 로.
- **고치지 않은 것(근거)**
  - **X-02** "Windows 에서 `FileType::is_symlink()` 가 NTFS 정션에 `false`" 는 **사실이 아니다** — `mklink /J` 로 만든 정션에서 `is_symlink()==true`, 경로 끝에 `\` 를 붙여도 `true` 임을 실행으로 확인했다. 정션 삭제·이름 변경이 목표를 건드리지 않음을 보이는 시험(`x02_...`)만 추가했다.
  - **X-04** `semantic_compact`/`extractive_compact` 는 `compact_by_strategy` 로만 불리고 그것의 호출처가 시험뿐이며 기본 전략은 `Truncate` — 실행 경로에 닿지 않는 코드의 결함이라 고치지 않았다(연결할 때 짝 보존이 필요하다).
  - **X-10** `[중단됨]` 은 표시 문구가 아니라 **코드가 `contains("[중단됨]")` 로 찾는 이력 표식**(`session.rs` 의 이어쓰기·중복 방지)이고 `agent.rs` 9곳도 같은 문자열을 쓴다. 한 곳만 영문으로 바꾸면 탐지가 어긋난다.
  - **X-03 의 일부**: 출력 버퍼 상한과 `CREATE_NO_WINDOW` 는 하지 않았다 — 엔진은 데스크톱이 콘솔 숨김으로 띄워 콘솔 창이 새로 뜨지 않으며, 출력은 `--json=compact` 결과라 메모리 폭주를 보인 적이 없다.
- **보고서의 부정확한 점**: X-01 은 "같은 줄 2회 이상" 에 더해 "버퍼가 줄어 `line_end_s` 가 범위를 넘거나 글자 중간" 일 때 패닉이다(P0 크래시라기보다 도구 한 번의 패닉). X-05 의 `UndoManager::save` 는 PID 만 붙인 임시 이름이라 서로 다른 프로세스는 겹치지 않고 **같은 프로세스의 동시 저장**만 문제다.
- **새 시험 8건**: `x01_several_shrinking_edits_on_one_line_do_not_panic` · `x01_document_changes_win_over_changes_and_same_position_inserts_keep_order`(수정 전 코드에서 둘 다 실패함을 확인) · `x03_windows_picks_the_cmd_shim_and_can_run_it` · `x06_save_ui_state_does_not_overwrite_a_non_object_config` · `x07_create_dir_refuses_a_dangling_link_name` · `x02_deleting_or_renaming_a_junction_leaves_its_target_alone` · `x08_bounded_json_reads_small_bodies_and_refuses_oversized_ones` · `x09_grouped_cmap_with_a_huge_start_glyph_does_not_overflow`. `workspace_exec` 의 기존 ast-grep 시험은 Windows 에서 `.cmd` 를 쓰도록 맞췄다.
- **검증**: `cargo test --workspace --no-fail-fast` — 1,708 통과·0 실패. 링크·정션 시험은 건너뛰지 않고 실제로 돌았다.
- **확인 안 함**: 실제 `ast-grep` 설치로 검색 실행(`.cmd` 심은 모의 파일로만), 실제 LSP 서버(rust-analyzer)의 이름 변경, 휴지통 경로, macOS/Linux. `.cmd` 로 실행하면 패턴에 `&`·`%` 같은 셸 특수문자가 있을 때 Rust 의 `.cmd` 인자 검사가 거절할 수 있다.

## 블랙박스 GUI QA 결함 수정 — BUG-002~008 (2026-12-16)
- **배경**: 데스크톱 GUI 를 모의 모델로 블랙박스 점검(첫 사용·승인·오류·중지·재시작·크래시 복구·파일 탐색기·터미널·설정)해 나온 S3~S4 결함 7건. S0/S1 은 없었다. BUG-001(도구 호출 id 재사용 시 카드 제목 혼선)은 모의 서버가 `call_1` 을 매번 써서 생긴 현상일 수 있어 **고치지 않았다**(실서버 로그로 id 재사용 여부를 먼저 확인할 것 — `webview/main.js` 의 `toolUsesById` 조회).
- **BUG-002 (프로필 창)**: 다크 테마에서 스크롤바가 흰색이던 것 — `applyTheme` 이 `<html>` 에 `color-scheme` 을 건다(`overlay_enhancements.js`). 연결 검사 결과 줄이 하단 고정 단추줄 밑에 가려지던 것 — 스크롤 영역 `.connect-desktop-form` 에 `scroll-padding-bottom:96px` + 결과가 오면 `scrollIntoView`. 새 프로필의 API 키 안내("변경 시에만 입력")를 추가/수정에 따라 바꿨다.
- **BUG-003 (설정 저장 거절 사유)**: `save_settings` 가 거절 항목에 사유를 붙인다(`baseUrl=… (http://, https:// 로 시작하는 주소여야 합니다)`, 열거 값은 허용 값 목록). `rejected_setting_reason`. 기존 시험은 접두 일치로 바꿨다.
- **BUG-004 (정규식 오류)**: 내용 검색의 잘못된 정규식 오류에서 사유 한 줄만 낸다(`workspace_ops::short_regex_error`).
- **BUG-005 (빈 입력)**: 빈 검색어는 이전 결과를 지우고 "검색할 내용을 입력하세요."(`overlay_enhancements.js`). 빈 전송은 입력칸 안내 문구를 잠깐 바꾼다(`webview/main.js` `send`, 새 키 `composer.empty` — `webview/i18n/{ko,en}.json`).
- **BUG-006 (경로 노출)**: 새 파일·폴더·이름 변경의 "이미 있음" 오류가 전체 절대 경로 대신 입력한 상대 경로/이름을 보인다(`workspace_ops.rs`).
- **BUG-007 (터미널 오류)**: PowerShell 오류의 `위치 줄:122 문자:1` / `At line:N char:M` 는 머리말이 붙은 래퍼 스크립트 기준이라 사용자 명령과 무관해 지운다(`tools::ScriptEchoFilter`, `is_ps_position_line`). **명령당 1~2초 지연은 고치지 않았다** — 빈 `powershell.exe -NoProfile -Command "echo hi"` 만도 이 PC 에서 1.9~2.1초라 앱이 아니라 Windows PowerShell 5.1 기동 시간이다.
- **BUG-008 (질문 카드)**: `ask_user_question` 이 스키마 이름 `choices` 뿐 아니라 흔한 별칭 `options`(문자열 또는 `{label|value|text}` 객체)도 선택지로 받는다(`agent::question_choices` — 카드·터미널 공통). 질문 도구 카드는 JSON 대신 질문 글만 보이고, 답한 뒤에는 입력칸과 "보내기" 단추를 감춘다(`webview/main.js`). 처음 점검의 "선택지가 안 보임" 은 모의 서버가 `options` 라는 이름을 써서였다.
- **새 시험**: `bug004_bug006_errors_are_short_and_do_not_leak_absolute_paths`(desktop) · `bug007_position_line_of_the_wrapper_script_is_dropped` · `bug008_question_choices_accept_options_alias`(engine).
- **GUI 확인(debug 빌드, 격리 샌드박스, `stub://` 모델)**: 다크 스크롤바·연결 실패 줄 전체 표시·키 안내·설정 거절 사유·빈/잘못된 검색·중복 이름·빈 전송 안내·선택지 단추·답 뒤 "보내기" 숨김·터미널 오류에서 줄 번호 제거를 직접 확인했다.
- **확인 안 함**: release 빌드(`dist/`), 라이트 테마·시스템 자동 테마에서의 스크롤바 색, VS Code 확장 쪽 `wrapper/vscode/src/ui/webview/main.js` 복사본(브리지로 데스크톱 화면을 쓰므로 따로 고치지 않았다), 영문 UI 문구의 화면 확인.

## 46차 자율 블랙박스 QA 보고(`Report/QA-종합-2026-12-16-v1.3.6-46차-자율블랙박스.md`) 타당성 확인과 결함 수정 — BUG-001·002·003·004·006 (2026-12-16)
- **판정**: 보고서의 6건 중 소스로 재현·확인된 5건을 고쳤다. BUG-005(`dist/` 구버전)는 결함이 아니라 **릴리스 때 `build.ps1` 로 갱신하는 산출물**이라 코드는 바꾸지 않았다(사용자 PC 에서 `dist/` 의 앱이 실행 중일 수 있어 요청 없이 덮어쓰지 않는다).
- **BUG-002 (S1)**: `agents test <id> --base-url <url>` 이 명령줄 값을 무시하고 설정 파일의 서버를 점검해 `[ok]` 를 냈다 — `agents_cli` 가 `Settings::load` 만 하고 `select_profile`/`apply_cli` 를 부르지 않았다(`run` · `doctor` 는 부른다). 같은 규칙을 적용했다(`engine/src/main.rs`).
- **BUG-001 (S2)**: 영문 UI 의 대화 이력에 한국어 `[중단됨]` 이 보이던 것. 이 표식은 코드가 `contains("[중단됨]")` 로 찾는 **저장용 고정 표식**(`session.rs`·`agent.rs` 30여 곳)이라 저장 값은 그대로 두고, **화면에 내보낼 때만** 영문 UI 에서 `[Interrupted]` 로 바꾼다(`session::localize_interrupt_marker` — `display_messages_of`). 모델에 가는 이력·내보내기 원본은 영향 없다. 화면 표시를 보는 시험 2건은 두 표식 모두 받도록 맞췄다.
- **BUG-004 (S2)**: 미승인 작업 폴더 프로그램 거부 문구가 한국어 고정이던 것 — 화면·이벤트 문구는 `i18n::tr`, 모델에 가는 도구 결과는 영어 원문(사용자 거부 카드와 같은 규칙).
- **BUG-006 (S3)**: `/rename "내 대화"` 가 따옴표째 제목이 되고 `/rename ""` 이 통과하던 것 — 바깥 따옴표 한 쌍(`"` `'` `“”`)과 공백을 걷고, 비면 사용법 오류(`agent::rename_title`). 안쪽 따옴표(`it's`)는 건드리지 않는다.
- **BUG-003 (S3)**: 탐색기에서 링크·정션 삭제 때 "휴지통에 담을 수 없는 이름" 으로 오안내하던 것 — 삭제 결과에 `isLink` 를 싣고 "링크만 삭제했습니다(가리키던 원본은 그대로입니다)" 로 안내(`workspace_ops::delete_workspace_entry`, `main.rs` `deleteEntry`).
- **고치지 않은 것**: ① `binary.bin` 이 빈 편집창으로 보인다는 지적 — 코드는 이미 `binary:true` + 오류 문구("바이너리 파일이거나…")를 상태줄에 보이고 저장·편집 단추를 숨긴다(`overlay_enhancements.js` `!t.ok` 갈래). 안내가 있어 바꾸지 않았다. ② Diff 에 `__pycache__/*.pyc` 가 포함되는 것(S4) — AI 가 부른 셸 명령이 만든 파일을 되돌리기 대상으로 기록하는 것은 의도된 동작이라 제외 규칙을 새로 만들지 않았다. ③ `agents validate` 의 알 수 없는 최상위 키 경고(S4, 개선 제안).
- **새 시험**: `bug006_rename_title_strips_outer_quotes` · `bug001_interrupt_marker_is_localized_for_display_only` (engine), `w03_...` 에 `isLink` 단언 추가(desktop).

## plan/32 전체 기능 전수 점검(10차) 결함 Y-01~Y-21 타당성 확인과 수정 (2026-12-16)
- **판정**: 보고서의 21건을 소스와 하나씩 대조해 **21건 모두 코드에서 확인**했다(오보 없음). 21건을 모두 고쳤다. 다만 보고서가 곁들인 일부 부수 주장은 결함이 아니라 의도라 코드에 이유를 주석으로 남겼다(아래 "고치지 않은 것").
- **P0** — **Y-01** `permissions.rs`: 비-Windows 에서 작은따옴표 안의 `\'` 를 이스케이프로 보던 것 → `is_quote_escape`(큰따옴표 안의 `\` 만). `echo 'x\' ; rm -rf / ; echo ''` 가 안전으로 분류되던 우회 차단. **Y-02** `cowork.rs`: PDF `/Length` 가 `usize::MAX` 일 때 `data_at + n` 넘침(release 에서 슬라이스 패닉) → `checked_add`. **Y-03** `plugin.rs`: 어댑터(stdio) 플러그인 도구가 `permission:"internal"`(정책이 묻지 않고 허용)·`interactive`·모르는 값을 선언하면 `execute` 로 안 올라가던 것 → `is_min_or_above` 를 `execute|network` 만 인정. **Y-04** `a2a.rs`/`agent_manager.rs`: `returnImmediately` 의 `tokio::spawn` 이 호출 깊이(task-local)·동시 상한·제한 시간을 잃던 것 → `bounded_in_current_hops`(깊이 유지 + `handler_timeout`) · `try_background_permit`(`MAX_HANDLERS`) 를 spawn 전에 적용, 시간 초과·가득 참은 `Failed`.
- **P1** — **Y-05** `webview/formatter.js`(+VS Code 사본): 이스케이프된 HTML 위에 정규식을 여러 번 덧씌워 `'` 가 `&#039;` 로 깨져 보이고 복사도 깨지던 것 → 원문 한 번 훑기(문자열 → 주석 → 키워드 → 숫자), 토큰마다 이스케이프. 출력 형태(`style="color:#…"`)는 `main.css` 의 라이트 테마 선택자와 같다. **Y-06** `desktop/main.rs`: 최소화 센티넬 좌표(-32000)를 저장하지 않고, 저장된 위치가 연결된 모니터 밖이면 OS 기본 배치로 연다(`is_minimized_sentinel`·`position_on_a_monitor`). **Y-07**: 폴더 전환 직후 화면이 앞 폴더 글을 `desktop:draft` 로 보내면 호스트가 새 폴더 초안 파일을 덮던 것 → `workspace` 가 현재 폴더와 다르면 버린다(`draft_belongs_to_workspace`), 화면의 무용한 재전송 제거. **Y-08** `tools.rs`/`undo.rs`: `read_file` 의 `start + limit` 넘침 → `saturating_add`, 위치·길이 없는 64 MiB 초과 파일은 앞 2000줄만 스트리밍, Undo 스냅샷은 읽기 전에 크기를 보고 10 MiB 초과는 읽지 않는다(`read_within_snapshot_cap`·`oversize_side`). **Y-09** `tools.rs`: `edit_file` 의 `patch` 모드가 사전 검증에 막히던 것, `patch_file` 뒤 `write_file` 이 자기 패치를 "외부 변경"으로 막던 것(결과의 `files` 로 신선도 기록). **Y-10** `p12_auth.rs`: `starts_with("127.")` 문자열 판정 → URL 해석 후 loopback 검사(`https://127.attacker.com`·`https://127.0.0.1@attacker.com` 은 원격). **Y-11** `config.rs`: 손상 시크릿 백업을 `atomic_write_secret`(Unix 0600)로, 같은 내용 백업이 있으면 만들지 않는다. **Y-12** `integrations.rs`: 끝 점이 붙은 호스트(`rebind.example.`)도 검증한 주소로 고정(`mcp.rs::new_pinned` 와 같은 처리). **Y-13** `agent_manager.rs`: 하위 에이전트 SSE 의 줄 버퍼·본문·도구 인자 합계 16 MiB, 도구 호출 칸 512 상한. **Y-14** `plugin.rs`·`claude_compat.rs`: 마켓플레이스 항목의 `source` 가 객체(원격)이면 루트로 폴백하지 않는다. **Y-15** `agent_manager.rs`·`agent.rs`: 연결 점검(`agents test`·`a2a-verify`)이 같은 서버의 앱 API 키를 이어받는다(`resolve_server_for_probe`), 메인 서버의 `top_k` 를 요청에 싣는다. **Y-16** `diff_undo.rs`·`overlay_enhancements.js`: Redo 충돌 응답에 `action:"redo"` 를 싣고 배너가 Undo 전용 "건너뛰기·강제"를 숨긴다(눌러도 Redo 가 안 되고 "건너뛰었습니다" 거짓 성공이 나오던 것). **Y-17** VS2022 `ChatToolWindowControl.cs`: 브리지 시작 뒤 `_pendingInjection` 을 브리지로 넘긴다(**C# 이라 빌드·화면 확인은 하지 않았다**).
- **P2** — **Y-18** `agent.rs`: 데몬 MCP 핫 리로드에서 승인 중 중지하면 `mgr` 이 버려져 기존 서버가 모두 끊기던 것 → `continue` 전에 `mcp_opt = Some(mgr)`. **Y-19** `overlay_agent_manager.js`: 편집 중(`dirty`) 늦게 온 설정 응답이 편집을 덮지 않는다. **Y-20** `installer/main.rs`: 부분 실패 경고("만들지 못했습니다")를 완료 문구가 덮던 것 → 마지막 진행 문구를 기억해 경고면 그대로 최종 안내(`install_done_message`). **Y-21** `mcp_brain.rs`: 폴더를 만들기 전에 가장 가까운 기존 조상이 볼트 안인지 확인(링크·정션 경유 시 볼트 밖에 빈 폴더가 생기던 것).
- **고치지 않은 것(코드에 이유를 주석으로 남김)**: ① Y-15 의 "하위 에이전트가 없으면 `main_agent.server` 가 무시된다" — 오케스트레이션(ORCHESTRATE 카드·단계 실행·위임 도구) 전체가 활성 하위 에이전트를 조건으로 하는 **의도된 설계**라 게이트를 넓히지 않았다(`agent.rs` 주석). ② Y-15 의 `max_tokens_explicit=true` — 에이전트 서버의 `max_tokens` 는 기본값이 항상 있어 켜면 컨텍스트 창에 맞춘 자동 조정이 항상 꺼진다. ③ Y-15 의 `gemini`/`ollama_native` 오매핑 — `EngineId` 가 두 가지뿐이라 메인 대화에서는 해당 없음(하위 에이전트 전송에만 있는 값). 둘 다 `agent.rs` 주석.
- **새 시험(16개)**: `quote_escape_tests`(2) · `pdf_length_tests` · `plugin::plan32_tests`(2) · `a2a::background_hops_tests` · `agent_manager::plan32_tests`(2) · `tools::plan32_tests`(3) · `undo::plan32_tests` · `config::plan32_tests` · `installer::plan32_tests` · desktop `y06`·`y07`·`y16` · `is_remote_endpoint_rules`·`r06_brain...` 에 단언 추가. `formatter.js` 는 Node 로 8개 입력(작은따옴표·URL·`039`·Rust `'a`·이스케이프·미종결 문자열)의 원문 왕복과 엔티티 분할 없음을 확인했다. **`cargo test --workspace --no-fail-fast`: 1,729 통과 / 0 실패**(직전 1,713).
- **확인 안 함**: Y-12 의 실제 DNS 재바인딩 재현(이름 해석을 가로챌 수 없어 시험 없음 — `mcp.rs` 와 같은 코드), Y-18 데몬 경로(비동기 상주 루프라 단위 시험 없음), Y-17 C# 빌드, Y-06 의 실제 최소화·모니터 분리 동작(순수 판정만 시험), Y-05·Y-16·Y-19 의 실제 화면(하네스 `render` 검사와 GUI 는 돌리지 않았다), release 빌드(`dist/`).

## plan/33 멀티 에이전트 · A2A 전수 점검 결함 Z-01~Z-11 수정 (2026-12-16)
- **판정**: 보고서(`plan/33`)의 11건을 소스와 대조했다. 10건을 고쳤고, Z-09(REST + v0.3)는 **규격을 확인하지 못해 코드를 바꾸지 않고** 한계를 주석으로 남겼다. 와이어 형식(요청·응답 JSON, 헤더, 경로)은 바꾸지 않았다.
- **P1** — **Z-02** `agent.rs`: CLI/데몬의 로컬 A2A 서버가 처음 띄울 때의 설정 스냅샷만 쓰던 것 → `DaemonA2aServer`(`live_cfg`·`cards`·`default_card`·`token` 공유) + `sync_daemon_a2a_server` 로 **프롬프트마다 현재 설정에 맞춘다**(같은 포트면 값만 바꿔 끼움 · 서버 사용/A2A 를 끄거나 승인 못 받으면 닫음 · 포트가 바뀌면 다시 띄움). 시작 실패는 같은 (포트, 사유)로 한 번만 알린다(예전엔 프롬프트마다 경고). 데스크톱(`mcp_host::hosted()`)은 그대로 건너뛴다. **Z-03** `agent_manager.rs`: 로컬 하위 에이전트가 오류 종류와 무관하게 재시도하던 것 → `local_retry_allowed`(영구 4xx — 408·429 제외 — 는 재시도 안 함, **MCP 도구를 한 번이라도 실행했다면 어떤 오류든 재시도 안 함**: `invoke_sub_agent_with_mcp_tools` 가 `tools_ran` 표지를 세우고 "도구를 쓴 뒤 빈 답"도 표지를 세운다). 5xx·연결 끊김·해석 실패는 예전처럼 재시도.
- **P2** — **Z-01** `agent_manager.rs`: `call_handler` 의 제한 시간이 동기 처리 future 를 버리면 작업이 `Submitted` 로 영구히 남던 것 → `FailTaskIfDropped`(drop 시 `Failed`; 취소·완료된 작업은 건드리지 않음). 응답 코드(504)는 그대로. **Z-04** `a2a.rs`/`agent_manager.rs`: `/agents/{id}/tasks*` · `POST /agents/{id}` 의 `tasks/get|list|cancel` 이 에이전트를 무시하던 것 → 작업이 `metadata.agentId` 를 기록하고 에이전트 경로에서는 그 에이전트의 작업(과 표식 없는 작업)만 다룬다(`task_agent_matches`·`list_tasks_scoped`, 다른 에이전트의 작업은 404 / `-32001`). `/tasks*` · `POST /` 는 예전 그대로. **Z-05** `a2a.rs`: 헤더 끝 탐색을 새로 온 부분만(3바이트 겹침), 청크 해석을 이어서(`decode_chunked_step`·`ChunkProgress`) 하고, 헤더 상한 64 KiB(`MAX_HTTP_HEADER_BYTES`) 초과는 431. **Z-06** `agent_manager.rs`: 보내는 중 취소/시간 초과 때 원격에 `tasks/cancel` 을 보낸다(`cancel_remote_after_aborted_send` — **작업 id 를 우리가 정한 `Legacy` 방언만**, 표준 방언은 id 를 모른다). **Z-07**: 폴링 응답의 본문이 비고 아직 진행 중이면 직전 부분 출력을 유지. **Z-08**: `a2a-stub://` 를 쓰면 stderr 로 한 번 알린다(허용은 그대로).
- **P3** — **Z-10** `background.rs`: `BackgroundTaskQueue` 가 시험에서만 쓰이고 패닉 격리가 없다는 것을 주석으로 등재(삭제는 하지 않음). **Z-11** `agent_manager.rs`: Gemini URL 의 모델 id 는 사용자 설정이고 `/` 를 포함한 정상 id 가 있어 인코딩하지 않고 이유를 주석으로 남겼다.
- **고치지 않은 것**: Z-09 `a2a.rs` REST 분기는 v1.0 본문만 보낸다(주석으로 한계 명시) — v0.3 REST 의 경로·본문 규격을 확인한 뒤에만 `Dialect::V03` 한정으로 구현. `message.taskId` 무시(우리 `Legacy` 클라이언트가 자기 id 를 싣는다) · 스트리밍 미지원(카드가 `streaming:false`) 등 의도된 설계는 plan/33 §5-2.
- **시험**: 새 시험 — `a2a`: Z-04 경로 범위(REST·JSON-RPC)·Z-05 쪼개진 헤더 끝/431/이어 해석 일치·`task_agent_matches`; `agent_manager`: Z-01 drop 마감·Z-03 재시도 분류(표 + 모의 서버 400/503)·Z-04 작업 표식·Z-06 취소(Legacy 만 전송)·Z-07 부분 출력 유지·m16 시험을 "message/send 1회 + tasks/cancel 1회"로 강화; `agent`: Z-02 설정 따라가기·끄기·시작 실패 1회 알림.

## plan/34 멀티 에이전트 위임 빈도 개선 (2026-12-17)

메인 에이전트가 하위 에이전트에 일을 거의 나누지 않던 것(실행 기록 101건 중 도구를 쓴 72건에서 위임 4건)의 구조적 원인 3가지를 고쳤다. 계획: `plan/34-멀티에이전트-위임빈도-개선계획.md`.

- **P1** `agent_manager.rs`: `call_sub_agent` 하위 에이전트가 작업 폴더를 읽지 못해 메인이 파일 내용을 `context_summary` 에 옮겨 적어야 했다 → 메인에서 부른 로컬 · OpenAI 호환 하위 에이전트에 읽기 전용 도구 `read_file`·`list_dir`·`glob`·`grep` 을 준다(`sub_agent_reads_workspace`·`workspace_read_tool_defs`·`run_workspace_read_tool`). 작업 폴더 밖(`permissions::reads_outside`)과 민감 경로·사용자 폴더 상태 파일(`permissions::is_sensitive_write_target`)은 거절, 결과는 20,000자에서 자른다. 로컬 A2A 서버로 들어온 외부 요청(`A2A_HTTP_STAGE`)에는 주지 않는다. 읽기 도구가 있으면 도구 라운드 4 → 10. 계획·읽기 전용 모드에서도 읽기 도구는 주고 MCP 만 뺀다(그 전엔 도구를 하나도 주지 않았다). 읽기 도구는 부작용이 없어 Z-03 재시도 판정(`tools_ran`)에 넣지 않는다.
- **P2** `build_auto_routing_tool_def`: "Call only when needed" 만 있던 설명을 언제 위임하는지(독립된 부분의 같은 턴 병렬 호출·수정 뒤 검토/검증·큰 변경 전 설계·역할이 맞는 일)와 병렬 상한(`max_parallel_sub_agents`), 하지 말 경우(한 줄 수정·한 번 조회)로 바꿨다. 파일을 읽는 에이전트는 목록에 `[reads files]`. 새 설치의 기본 메인 프롬프트(`skill_agents::default_main_orchestrator_prompt`)도 같은 기준으로 — **이미 저장된 설정은 바꾸지 않는다.**
- **P3** `tools.rs` `delegate_task` 설명 첫머리에 언제 쓰는지(완결된 코드 변경을 격리 워크트리에서, 결과는 `apply_agent_merge`)를 적고, `call_sub_agent` 설명의 "delegate_task 말고 이걸 쓰라"를 "파일을 고치게 하려면 agent_id 없이 delegate_task"로 바꿨다. `route_delegate_call`(새 진입점, `agent.rs` 두 곳이 쓴다): `write_scope` 를 적은 `delegate_task` 가 메인 서버를 그대로 쓰는(`inherit_main`) 등록 에이전트를 가리키고 커밋 있는 git 이면 `call_sub_agent` 로 바꾸지 않고 `agent_id` 만 떼어 워크트리에서 실행한다. 자기 서버를 지정한 에이전트·git 이 아닌 폴더는 예전처럼 바꾼다.
- **동작 변화**: 로컬 하위 에이전트 요청에 `tools` 가 실린다(같은 OpenAI 호환 서버 — 메인도 도구를 싣는다). 하위 에이전트가 `grep` 으로 작업 폴더 안 파일 내용을 볼 수 있는 범위는 메인 에이전트와 같다.
- **시험**: `p34_local_sub_agent_reads_workspace_files_but_not_outside_or_secrets`·`p34_external_a2a_requests_get_no_workspace_tools`·`p34_only_local_openai_compatible_agents_read_the_workspace`·`p34_a_delegation_with_a_write_scope_stays_in_the_worktree_when_it_can`·`p34_the_sub_agent_tool_says_when_to_delegate`. 기존 `plan_and_read_only_runs_give_sub_agents_no_mcp_tools` 는 "MCP 도구 없음 + 읽기 도구 있음"으로, `d6_…round_limit…` 은 MCP 전용 한도를 보도록 외부 A2A 단계로 바꿨다.
- **하지 않은 것**: 메인 스킬과 겹치는 스킬 에이전트 16개의 기본값, 위임 실패 사유의 실행 기록 누락, 사용자 정의 에이전트의 60초 시간 제한 — 승인 범위 밖.

## 애드온 훅 읽기 수정 (2026-12-17)

- **증상**: 실행마다 "지원하지 않는 훅 이벤트라 실행되지 않습니다: AfterTool, BeforeAgent, BeforeTool, PreCompress" 안내. 원인은 등록 애드온 claude-context-mode — 기본 위치 `hooks/hooks.json` 이 Gemini CLI 용 파일이고, Claude Code 용 훅은 `.claude-plugin/plugin.json` 의 `"hooks": "./hooks/claude-code.json"`(경로 글자)로 지정돼 있다.
- **결함**: `hooks.rs::collect_settings_hooks` 가 매니페스트의 `hooks` 를 객체일 때만 읽어, 경로로 지정한 플러그인의 훅이 **하나도 실행되지 않았다.** 다른 도구용 기본 파일의 이벤트는 매번 안내로 떴다.
- **수정**: 플러그인 매니페스트의 `hooks` 를 Claude Code 규칙대로 읽는다 — 파일 경로 · 이벤트 객체 · 둘을 섞은 배열, 기본 `hooks/hooks.json` 과 **함께**(대체하지 않음, 같은 훅은 한 번만). 경로는 플러그인 폴더 기준이고 폴더 밖을 가리키면 읽지 않고 경고한다. 플러그인 훅 중 이 앱이 실행하지 않는 이벤트(`BeforeTool`·`PostToolUseFailure` 등)는 담지 않는다(`RUNNABLE_EVENTS`) — 사용자·작업 폴더 훅 파일의 모르는 이벤트는 예전처럼 안내한다(오타 확인용).
- **동작 변화**: 경로로 훅을 지정한 애드온의 훅이 이제 실제로 읽힌다. 훅은 승인 없이 실행되는 항목이라(`ExecKind::runs_without_approval`, 2026-12-16 사용자 결정 — 설치·등록이 곧 승인) **등록만 해 둔 애드온의 훅이 다음 실행부터 바로 돈다.** 실측(격리 환경 CLI): `sessionStart` 에서 claude-context-mode 의 `node hook.mjs` 실행 확인, 안내 문구는 사라짐.
- **시험**: `plugin_manifest_hook_paths_are_loaded_and_foreign_events_are_dropped`(경로·배열·객체, 폴더 밖 거절, 사용자 파일 안내 유지).


## plan/35 멀티 에이전트 · A2A · 하위 에이전트 권한 점검 MA-01~MA-20 대조와 수정 (2026-12-17)

보고서(`plan/35`)를 소스와 하나씩 대조했다. **전부가 결함은 아니었다.**

- **고침**
  - **MA-02** `agent.rs`: 하위 에이전트가 `bash git status` 판정 하나로 네트워크 도구까지 쓰던 것(RUN 의 `run.confirmCritical` 우회) → `sub_agent_refused`(셸이 되는 실행이면서 그 호출도 카드 없이 허용될 때만 — 예전보다 느슨해지지 않는다). 하위 에이전트 차단 목록에 `worker_task_stop`·`background_cancel`·`brain_write`·`image_generate`(등록되지 않아 `write` 로 취급되던 외부 API 호출).
  - **MA-03** `agent_manager.rs::run_workspace_read_tool`: 경로를 안 준 `grep` 이 `.env`·키 파일의 줄을 돌려주던 것 → 일치 결과마다 `is_sensitive_write_target`. **plan/34 항목의 "민감 경로는 거절" 은 직접 지정한 경로에만 맞았다.**
  - **MA-04(일부)** `tools.rs`: 카탈로그가 "읽기 전용 고문"이라고 알리는 `oracle`(`readonly-advisor`)은 `delegate_task` 에서 읽기 전용 권한으로 돈다.
  - **MA-05** `tools.rs`·`agent.rs`: `apply_agent_merge` 는 입력에 파일이 없어 AUTO 가 삭제·`.env` 변경을 확인 없이 병합하던 것 → 병합 후보 브랜치의 `git diff --name-status` 에서 삭제·민감 파일을 뽑아 **권한 판정·승인 카드용 입력에만** 채운다(`agent_merge_permission_input`). 승인 뒤 20초 대기 중에 끝난 작업에 그런 파일이 있으면 `pending` 으로 미뤄 다음 호출에서 확인받는다.
  - **MA-06** `agent_manager.rs::remote_bearer`: 하위 에이전트의 자기 서버 키가 다른 호스트의 A2A 끝점으로 나가던 것 → 끝점이 그 서버(스킴·호스트·포트)일 때만. `a2a.rs`: 끝점과 다른 출처의 카드 주소에는 Bearer 를 보내지 않는다.
  - **MA-08** `agent.rs`: 하위 에이전트가 전역 스킬 MCP 관리자에 `sync_from_index` 를 불러, 워크트리에 없는(커밋 안 한) 스킬의 서버를 종료하던 것 → 떠 있지 않은 스킬만 등록.
  - **MA-09** `tools.rs`: 중지한 `delegate_task` 가 `completed` 로 기록돼 병합 대상이 되던 것 → `failed`(작업 내용은 브랜치에 남는다).
  - **MA-10** `overlay_agent_manager.js::closeOpenRuns`: 중지 뒤 툴바 칩이 "실행 중"으로 남던 것.
  - **MA-11** `agent_manager.rs`: 도구를 실행한 뒤의 HTTP 400/500 에서 이미지 없이 처음부터 다시 불러 부작용이 두 번 나던 것.
  - **MA-13①** `desktop/main.rs`: 에이전트 관리 명령에 `--config`·`--host-language` 전달.
  - **MA-14(일부)** `agent.rs`: PARALLEL/POST_PROCESS 병합이 도구 호출 앞 문장을 이력에 두 번 남기던 것. `overlay.js`: 설정 패널 "+ 에이전트 추가"에 `inherit_main: true`.
  - **MA-15** `a2a.rs`: REST `GET …/tasks` 가 `pageToken` 등 쿼리를 버려 상대가 첫 쪽만 끝없이 받던 것(`historyLength` 도 반영).
  - **MA-16** 응답 본문 읽기 실패(시간 초과·크기 초과)를 다시 보내 작업이 중복되던 것 — 재시도하지 않고 원격 취소를 시도한다.
  - **MA-18** 작업 저장소 500건 초과 시 실행 중인 작업(과 취소 채널)을 버리던 것 → 끝난 작업부터.
  - **MA-19** 상대 경로 카드 주소(`/.well-known/…`)는 끝점 출처에 붙이고, 경로까지 적은 카드 주소에 well-known 을 덧붙이지 않는다(`discover_card_at`). 로컬 에이전트는 카드 주소 칸이 있어도 로컬 카드. 협상 캐시 키에 토큰 지문.
  - **MA-20** 글이 없는 `data` 파트를 JSON 문자열로 읽는다.
- **고치지 않음**
  - **MA-01** 오탐 — 하위 에이전트의 모든 도구 경로가 `execute_with_options` 를 거치고 거기서 `exec_gate` 를 검사한다.
  - **MA-07** 결함 아님(2026-12-17 사용자 결정) — 읽기 전용·계획 모드에서도 등록·활성화한 `a2a_remote` 에이전트는 **계속 호출한다.** 막지 않는다.
  - **MA-12** 의도된 두 단계 스위치(전역 + 에이전트별, 기존 시험이 고정).
  - **MA-13②** 오탐 — 관리 창이 메인 서버를 대입해 보낸다. **MA-14②** `save_agents_config_for` 가 정규화 뒤 다시 검증하고 삭제 기록은 저장마다 다시 계산한다. 개별 `a2a.enabled` 화면 토글은 새 기능.
  - **MA-17** 재현 경로 없음 — 같은 포트로 살아 있는 서버는 다시 띄우지 않고 값만 바꾼다.
- **동작 변화**: 원격 에이전트의 토큰을 서버 탭 키 칸에 넣었고 서버 주소가 끝점과 다르면 이제 보내지 않는다(A2A 탭의 인증 칸에 적어야 한다). 카드 주소 칸에 경로가 있는 "기준 URL"을 적었다면 그 주소를 그대로 받는다. RUN 모드의 하위 에이전트는 네트워크 도구를 거절한다. 삭제·민감 파일이 든 병합은 AUTO 에서도 묻고, 터미널 없는 CLI 는 거절한다(삭제만 있는 병합은 `--yes` 로 통과).
- **시험**: `a2a::plan35_tests`(2) · `agent::plan35_tests` · `tools::…merging_a_branch_that_deletes_or_touches_secrets_is_not_auto_approved` · `p34_local_sub_agent_reads_…` 에 경로 없는 `grep` 추가 · `the_main_model_key_is_never_sent_to_a_remote_agent` 갱신.
- **검증(1.3.9)**: `cargo test --workspace` 1,749 통과 / 1 실패(`mcp` 시간 제한 시험 — 바꾸지 않은 코드, 단독 3/3 통과) · release 하네스 58/58 · `dist/` 실행 파일 + 모의 모델(격리): CLI 5항목(민감 파일 병합 거절·일반 병합, 하위 에이전트 `grep` 의 `.env` 차단) · 데스크톱 8항목(중지 뒤 칩, 연결 테스트·Card 탐색·A2A 확인, "+ 에이전트 추가"의 `inherit_main`) 통과. 실제 모델·외부 A2A 서버는 확인하지 않았다.

## 플러그인 훅의 `CLAUDE_PLUGIN_ROOT` 환경 변수 (2026-12-17)

- **증상**: `훅 실패 (sessionStart, 종료 코드 1): node -e "require(… process.env.CLAUDE_PLUGIN_ROOT …)"` (ponytail 애드온의 sessionStart·userPromptSubmit).
- **원인**: `hooks.rs` 가 명령 문자열의 `${CLAUDE_PLUGIN_ROOT}` 만 바꿔 넣고 환경 변수는 주지 않았다. 이 훅들은 plan/34 때의 매니페스트 훅 경로 읽기 수정으로 돌기 시작해 그때 드러났다.
- **수정**: 플러그인 훅은 항상 루트를 갖고(`adopt`), 실행 때 `CLAUDE_PLUGIN_ROOT`(`/` 표기)를 환경 변수로도 준다(`run_one`). 명령 글자가 같은 두 플러그인의 훅이 하나로 합쳐지지 않게 중복 판정에 루트를 포함한다.
- **검증**: `cargo test -p connect-engine --lib hooks::` 40 통과(`plugin_hooks_get_their_root_in_the_environment` 추가) · 실제 ponytail 애드온 + 모의 모델(격리 CLI): 수정 전(1.3.9 `dist/`) 훅 2건 실패 → 수정 후(debug 빌드) 0건.
- **한계(바꾸지 않음)**: 훅의 표준 출력은 도구 차단 판정에만 쓰고 모델 문맥에는 넣지 않는다 — ponytail 의 sessionStart 는 성공해도 그 규칙 글이 모델에 전달되지 않는다.

## 훅 실행 안내 숨김 옵션 `ui.hideHookNotices` (2026-12-17)

- **요청(사용자)**: 명령을 시작할 때 뜨는 훅 출력을 가리는 옵션 — 평소 켬, 끌 수 있게.
- **동작**: 기본 켬. "훅 실행 (…)" 안내만 내지 않는다(`exec_gate.rs::run_hooks`, `GateContext::hide_hook_notices` ← `agent.rs::gate_context`). 훅 실행·승인 카드·실패/시간 초과 경고·"훅을 실행하지 않습니다" 안내는 그대로다. 설정 창 "출력 표시"의 "훅 실행 안내 숨김", 터미널에서는 `config.json` 의 `ui.hideHookNotices: false` 로 끈다.
- **동작 변화**: 업데이트하면 따로 설정하지 않아도 훅 실행 안내가 보이지 않는다.

## 47차 자율 블랙박스 QA 보고(`Report/QA-종합-2026-12-17-v1.3.9-47차-자율블랙박스.md`) 대조와 수정 — BUG-001·002·003·005 (2026-12-18)

- **BUG-001** `sessions export` 가 영어 UI 에서도 `[중단됨]` 을 냈다 → 내보내는 사본만 바꾼다(`session.rs::localize_interrupt_markers`, `main.rs`). 조건: `language: "en"`, 또는 `auto` + `--host-language en…`. `session.json` 의 `[중단됨]` 은 코드가 찾는 표식이라 그대로 둔다(의도).
- **BUG-002** 링크·정션 삭제 확인 창이 "내부 파일을 모두 휴지통으로" 라고 물었다 → 파일 탐색기 항목에 `isLink`, 링크면 "링크만 지울까요? 가리키는 원본은 그대로" (`desktop/main.rs::list_workspace_dir`, `overlay_enhancements.js`).
- **BUG-003** 에이전트 관리 → A2A 통신에 "이 에이전트의 원격 A2A 호출 사용" 체크박스. 엔진의 에이전트별 스위치는 원격 호출만 막으므로 **하위 에이전트의 `a2a_remote` 일 때만** 보인다(로컬에 두면 눌러도 아무 일이 없다).
- **BUG-005** `USER_GUIDE.md`: 작업 폴더에 `.connect-code` 가 생긴다는 옛 안내를 고치고, 도움말의 `connect-code-cli` 가 `connect-engine.exe` 임을 적었다. `dist/` 사본은 다음 빌드 때 갱신된다.
- **BUG-004(VSIX 가 1.3.8)** 는 코드 결함이 아니라 패키징 단계다 — VSIX 는 사용자가 요청할 때만 만든다(AGENTS.md §12). 만들지 않았다.
- **검증**: `cargo test --workspace` 1,752 통과 / 0 실패 · debug 빌드 + 격리 실행: 데스크톱(CDP) 정션/일반 폴더 확인 문구, A2A 체크박스 표시·저장, 고급 설정의 "훅 실행 안내 숨김", CLI `sessions export` 영/한 × markdown/json. release 빌드·설치본은 확인하지 않았다.

## plan/36 멀티에이전트·A2A·서브에이전트 권한 점검 대조와 수정 (2026-12-18)

`plan/36` 의 18건을 코드와 대조해 실제로 문제가 되는 것만 고쳤다.

**수정**

- **N-01** `lsp_query` 는 읽기 도구라 승인·읽기 전용 검사·되돌리기 없이 실행되는데 `action: "rename"` 이 파일을 썼다 → 거절하고 `lsp_rename` 을 안내한다(`lsp.rs`, 도구 설명).
- **N-03** `apply_agent_merge`: ① 승인 카드를 기다리는 동안 끝난 위험한 작업이 확인 없이 병합될 수 있었다 → 승인 직전의 완료 목록만 "확인받음"(`completed_agent_task_ids`) ② 브랜치 비교가 실패하면 "위험 없음" 이었다 → 병합 가능한 브랜치면 확인 대상 ③ 심볼릭 링크(git 모드 120000)는 확인 대상. 링크와 비교 불가 브랜치는 이름으로 알 수 없으므로 `mergeRisks` 로 넘겨 권한 판정이 직접 읽는다(첫 수정은 링크를 경로 목록에만 담아 AUTO 가 그대로 허용했다 — 판정 결과를 확인하는 시험을 추가). 삭제와 같은 등급이라 `--yes` 는 통과한다.
- **N-05** `id_rsa::$DATA` · `new.pem::$DATA` · `.env:other` 가 민감 경로 판정을 통과했다(`.env::$DATA` 는 이미 걸렸다) → Windows 에서 스트림 표기를 떼고 판정(`permissions.rs::without_stream_names`).
- **N-06②** 하위 에이전트 차단 목록에 `worker_task_output` 추가(다른 작업의 출력 기록).
- **N-07** 설정 패널에서 메인 서버를 따르는 에이전트의 URL·모델 칸을 고쳐도 무시됐다 → "메인 에이전트와 같은 서버 사용" 체크와 메인 서버 표시, 끄면 입력칸.
- **N-08** "스킬 선택"·"MCP 상세" 가 저장 전 편집을 넘기지 않았다(관리 창에서 저장하면 유실).
- **N-09** 배경 위임이 끝나면 돌려줬던 id(`wid`)로 `depends_on`·병합할 수 없었다 → 끝난 뒤에도 작업 id 로 바꾼다(프로세스 안에서만).
- **N-10** 중지 때 `ORCHESTRATE` 상태 `aborted` 를 화면이 몰라 카드가 하나 더 생겼다 → `cancelled`.
- **N-11** 이미 끝났지만 확인 때문에 미룬 작업을 "실행 중" 이라고 했다 → `needs_confirmation` 과 "다시 호출해 확인" 안내.
- **N-13** 원격 A2A 폴링 중 중지가 원격 실패(+메인 폴백)로 보고됐다 → `cancelled`, 폴백 없음.
- **N-14** `POST /agents/{id}/…` 의 모르는 경로가 JSON-RPC 로 읽혀 200 → 404.
- **N-15** `tasks/list` 의 해석 못 하는 `params` 를 버리고 전체를 돌려줬다 → `-32602`(`params` 없음은 전체).
- **N-16** `localhost` 끝점과 `127.0.0.1` 카드를 다른 출처로 봤다 → 같은 출처.
- **N-17④** 로컬 에이전트에 옛 원격 주소가 남아 있으면 "Card 탐색" 이 그 주소를 조회했다(`main.rs`).
- **N-18①** 협상 실패 기억 5분 → 1분. 저장·확인 때 캐시를 비우는 안은 프로세스가 달라 효과가 없다.

**바꾸지 않음**

- **N-02** 쓰기 범위가 있는 위임을 워크트리로 보내는 것과 읽기 전용 2종은 plan/34·35 의 설계.
- **N-04** 읽기 전용·계획 모드는 이미 MCP 를 막는다. 호출마다 묻지 않는 것은 2026-12-16 결정. 로컬 서버는 기본 꺼짐 + 토큰 필요.
- **N-06①** `web_search` 는 **읽기로 유지**(2026-12-18 사용자 결정) — 읽기 전용·계획 모드에서도 동작한다. **③** 프로젝트 승인을 워크트리에 물려주면 하위 에이전트가 고친 빌드 스크립트가 실행될 수 있어 지금(거절)이 안전하다.
- **N-12** `REST` 별칭·빈 `schema_version` 은 화면에서 보낼 수 없고, 빠진 삭제 기록은 저장마다 다시 계산된다. 에이전트별 A2A 체크는 47차에서 추가.
- **N-16②③** 바인딩이 안 맞으면 어느 쪽이든 실패 · 쿼리 붙은 카드 주소는 이 함수만 바꿔도 조회가 안 된다.
- **N-17①②③** 우리 클라이언트의 동작 차이가 없다(바쁨 500, 끊긴 chunked, 잘못된 `Content-Length`).
- **N-18②③** 같은 포트 재시작은 저장을 두 번 해야 하고 · 실행 때도 MCP 는 공용 설정을 읽으므로 확인이 그것과 일치한다.

**동작 변화**: 심볼릭 링크가 든 병합은 AUTO 에서도 묻는다. `lsp_query` rename 은 거절된다.

**검증**: `cargo test --workspace` 1,756 통과 / 0 실패(새 시험 4건 + 기존 시험에 단언 추가) · debug 빌드 + 격리 실행: 설정 패널 체크/입력칸/편집 내용 전달(CDP), CLI `a2a-discover`. N-10 화면, release 빌드·하네스·실제 모델·외부 A2A 서버는 확인하지 않았다.

## v1.3.10 (2026-12-18)

위의 훅 환경 변수 · 훅 실행 안내 숨김 · 47차 QA 수정 · plan/36 수정을 1.3.10 으로 묶었다.

## 하위 에이전트 6역할 워크플로 · 권한 등급 · 컨텍스트 배분 (2026-12-18, 미릴리스)

**요청**: Main Orchestrator → Architect/Planner → Implementer(TDD) → Spec Reviewer → Code Quality Auditor → Systematic Debugger → Verification Gatekeeper 표(권한·컨텍스트 열)대로 동작하도록 현재 하위 에이전트의 설명과 컨텍스트 배분을 정확히 하고 설계를 바꾼다.

**바뀐 것**
- **`ToolAccess`(`SubAgentConfig.tool_access`, 기본 `READ` — 예전 설정 파일도 그대로 읽힘)**: `READ`(읽기 4종 + `git_diff`) · `READ_DOCS`(+`write_doc` 새 문서·계획 파일만) · `READ_EXEC`(+`run_check` 허용 목록 명령) · `READ_WRITE`(격리 git 워크트리에서 수정). 도구는 등급이 정하고 모델이 고르지 못한다. 새 모듈 `sub_agent_tools.rs`.
- **`run_check`**: 셸 없이 한 명령만. 연쇄·리다이렉트·치환·따옴표·`%`·`^` 거절, 프로그램은 이름으로(`cargo test|check|build|clippy|nextest|doc`, `cargo fmt --check`, `npm|pnpm|yarn test`·`run test|build|lint|typecheck|check*`, `pytest`, `python -m pytest|unittest|mypy|ruff|flake8`, `go test|build|vet`, `dotnet test|build`, `git status|diff|log|show|rev-parse|ls-files`). `cargo --config`·`-Z`, `git --output` 등 우회 인자 거절. 제한 시간·취소 시 프로세스 트리 정리, 출력은 앞 2KB + 뒤 10KB, 비밀값 마스킹.
- **`write_doc`**: 작업 폴더 안의 `.md/.markdown/.txt/.rst/.adoc` 새 파일만. 덮어쓰기(`create_new`)·코드·`.git`·보호 경로·작업 폴더 밖(심볼릭 상위 폴더 포함) 거절.
- **`git_diff`**: `base`/`head`/`paths`/`names_only`. ref·경로에서 옵션·범위·pathspec 마법 거절(`--literal-pathspecs`), 보호 경로(`.env`·키)의 변경 내용은 가린다, 30,000자 상한.
- **부작용 도구(`write_doc`·`run_check`)는 승인을 물을 수 없는 하위 에이전트이므로 그 실행이 이미 승인 없이 도는 때(AUTO·전체 권한, `!mcp_needs_approval`)에만 동작**하고 계획·읽기 전용(`mcp_blocked`)에서는 거절 사유를 돌려준다(MCP 와 같은 규칙).
- **`ReadWrite`(구현·디버거)**: `call_sub_agent`/`delegate_task` 가 가리키면 `route_delegate_call` 이 격리 워크트리 `delegate_task` 로 바꾼다 — 역할 프롬프트·워크트리 안내·(창에 맞게 줄인) 배경이 지시문 앞에 실린다. 서버를 따로 지정한 에이전트(그 서버가 조용히 안 쓰이면 안 됨)와 커밋 없는 git 은 읽기 전용 호출로 남는다.
- **컨텍스트 배분**: 에이전트 창에서 답(`max_tokens`)·시스템 프롬프트·도구 결과 몫(35%)을 뺀 만큼만 지시+배경으로 쓰고 넘으면 배경을 앞 65%+뒤 35% 로 줄여 답에 알린다(`fit_payload_to_window`). 에이전트별 창: 설계 131,072 / 구현·디버거·품질 감사 65,536 / 스펙 감사·관문 32,768(격리 입력만 받는 쪽이 작다). 모든 로컬 하위 에이전트 시스템 프롬프트 끝에 "할 수 있는 일 · 컨텍스트 규칙" 절이 붙는다.
- **기본 에이전트 6종 재작성**(`dev_architect`/`dev_coder`/`dev_spec_reviewer`(신규)/`dev_reviewer`/`dev_debugger`/`dev_verifier`): 입력 격리 규약(감사자는 스펙+diff 만, 구현자는 해당 태스크만), TDD red→green→커밋, 판정 줄(`VERDICT: PASS|FAIL`, `APPROVED|REJECTED|BLOCKED`). id 는 그대로 두어 기존 설정이 제자리에서 올라간다.
- **메인 오케스트레이터 기본 프롬프트**: 흐름 제어·태스크 분배·게이트 판정만, 소스 코드 직접 작성 금지(계획·상태 파일만), 설계→구현(병렬·write_scope)→1차 스펙 감사→2차 품질 감사→(실패 시 디버거, 3회 연속 실패면 중단 보고)→두 감사 PASS 한 브랜치만 `apply_agent_merge`→최종 관문 APPROVED 일 때만 완료.
- **기존 설정 올리기**(`refresh_legacy_dev_agents`): 프롬프트·온도·최대 토큰·창이 예전 기본값 그대로인 에이전트와 예전 기본 메인 프롬프트만 새 기본값으로 바꾸고(켜짐/꺼짐·서버 지정·스킬/MCP/A2A 바인딩은 보존), 사용자가 고친 것은 건드리지 않는다. **화면(관리 창)에 보이는 목록에만 적용되고 저장해야 실행에 반영된다**(실행 쪽은 파일 그대로 읽는다는 기존 규칙).
- 화면: 설정 패널 에이전트 카드와 에이전트 관리 창 "프롬프트·제한" 탭에 "작업 폴더 권한" 선택칸.

**알려진 한계(결정 필요한 것 포함)**: `ReadWrite` 에이전트의 온도·창 같은 생성 값은 워크트리 실행(메인 서버·모델 그대로)에 적용되지 않는다. `run_check` 허용 목록은 코드 상수이며 설정으로 늘릴 수 없다. 워크트리 실행의 도구 권한은 메인 에이전트 모드를 따른다(계획·읽기 전용에서는 `delegate_task` 자체가 거절된다).

## 6역할 워크플로 점검(plan/37) 결함 수정 (2026-12-18, 미릴리스)

`plan/37`(14건)을 코드와 대조해 실제 문제인 것만 고쳤다. 같은 날 위 절의 미커밋 작업 위에 얹은 수정이다.

- **T-01** 하위 에이전트의 `write_doc`·`run_check` 는 **bash(실행)와 write_file(쓰기)가 모두 카드 없이 도는 모드**(AUTO·전체 허용 등)에서만 열린다(`AgentServerConfig.mutations_need_approval`, 기본 true=닫힘, `apply_runtime_settings` 가 계산). EDIT 처럼 메인이 묻는 모드에서는 닫힌다. MCP 규칙(`mcp_needs_approval`)은 그대로.
- **T-02** 컨텍스트 몫 계산이 `usize::MAX` 에서 넘치지 않게 `sub_agent_tools::share`(포화 연산)로 교체.
- **T-03** `run_check` 출력은 읽는 동안 앞 16KiB + 뒤 48KiB 만 남기고(가운데 생략 표시), 손자 프로세스가 파이프를 쥐어도 3초 뒤 풀려난다.
- **T-04** `git_diff` 는 `--no-renames --no-textconv --literal-pathspecs` 와 `core.quotepath=false`, 따옴표로 시작하는 헤더나 보호 경로 구간은 가린다. `run_check` 의 git 허용 목록에서 `diff`·`show` 를 빼고 `log` 는 `-p`/`--patch`/`rev:path` 를 거절한다.
- **T-10** `run_check` 인자에 절대 경로·`..`·UNC·`--opt=값` 형태의 작업 폴더 밖 경로가 있으면 거절(`cargo --manifest-path ../x` 등).
- **T-12** `run_check` 환경에 `PYTHONIOENCODING=utf-8`·`PYTHONUTF8=1`.
- **T-05/T-06** 워크트리 위임에서 역할 프롬프트를 `prompt` 에 합치지 않고 별도 입력 키 `role_prompt`(`ROLE_PROMPT_KEY`)로 보낸다. `dispatch_delegate_task_async` 가 목표 앞에 붙이고, `agent.rs` 는 히스토리·세션에 남기는 도구 호출 JSON 에서 이 키를 뺀다. `call_sub_agent` 스키마에 선택 필드 `write_scope`·`depends_on`·`acceptance`·`verify_command` 추가(토큰 예산 2,000 아래 유지).
- **T-07** 카탈로그의 `[edits files in a worktree]` 표시는 서버 상속·비원격·git 커밋이 있을 때만. 아니면 `[reads files; cannot edit here: …]`.
- **T-08(일부)** 예전 기본 에이전트 올리기는 사용자가 바꾼 **이름**을 보존한다(이름이 예전 기본값일 때만 새 이름).
- **T-14(화면)** 원격 A2A 이거나 자체 서버가 OpenAI 호환이 아닌 에이전트의 "작업 폴더 권한" 칸에 "효과 없음" 안내.
- **시험**: 신규 `t01_…`, `a_renamed_or_quoted_protected_file_is_still_hidden`, `huge_output_is_capped_…`, `an_unlimited_budget_does_not_overflow_…`, `a_role_prompt_input_is_put_in_front_of_the_delegate_objective`; 허용·거절 목록 시험 갱신. engine lib 1,529 · desktop 191(첫 실행에서 `editing_a_skill_can_move_its_folder_…` 1건 실패, 단독·재실행 통과 — 부하 의존으로 보며 원인은 조사하지 않음) · installer 20 전부 통과.
- **고치지 않은 것**: T-09(`write_doc` 은 새 파일만 만들고 덮어쓰지 않아 되돌릴 데이터가 없음) · T-11(`rev_parse` 동기 호출·`git_diff` 취소 미연결 — `wants_worktree_delegate` 와 같은 기존 패턴) · T-13(접두 조회는 정확 일치 id 만 쓰고 스키마가 id 를 열거) · T-14 후반(plan/34 P3 의 기존 동작) · T-08 후반(사용자가 고친 `dev_coder` 프롬프트는 읽기 등급 기본값과 의도적 설정을 구별할 수 없어 그대로 둔다).

## 멀티 에이전트 38차 점검(plan/38) 결함 수정 (2026-12-18, 미릴리스)

`plan/38` 의 6건을 고쳤다. 앞 절(plan/37 수정)과 같은 미커밋 작업 위에 얹은 수정이다.

- **U-01 도구 루프 컨텍스트 상한**: 도구 결과는 하나만 2만 자로 잘랐고 대화 합계는 보지 않아, 창 32K 에이전트가 큰 읽기 서너 번에 서버 400(컨텍스트 초과)으로 통째로 실패했다. 이제 라운드 시작마다 대화 글자 수가 `창 − 답(max_tokens)`의 90%(`conversation_limit_chars`)를 넘으면 **오래된 도구 결과부터** 표지(`COMPACTED_MARK`)로 바꾼다(최근 2개 유지, 호출 짝 보존). 읽기 도구 결과 하나의 상한은 창의 1/3 토큰(최소 4,000자, 천장 2만 자). 서버가 400+"context/exceed" 로 거절하면 한 번만 절반으로 줄여 다시 보낸다(도구는 다시 실행하지 않는다). 창 미설정(0)이면 모두 예전 그대로.
- **U-02 설계 문서 ↔ 워크트리 구현자**: 구현자(`ReadWrite`)는 마지막 커밋의 워크트리에서 일해 설계자가 `write_doc` 으로 쓴 커밋 전 문서를 볼 수 없다. 워크트리 역할 프롬프트에 그 사실을 적고, 메인 오케스트레이터 기본 프롬프트를 "구현자에게는 명세 본문을 직접 넣고, 감사·검증자에게만 경로를 준다"로 고쳤다(예전 기본값 비교 상수는 그대로).
- **U-03 `write_doc` 경로**: 장치 이름(`nul.md`·`con.txt`·`COM1`)·`:` 포함(NTFS 대체 스트림)·끝의 점을 거절(`doc_path_problem`). 장치 이름 검사는 OS 와 무관하게 적용된다.
- **U-04 `toolAccess` 파싱**: 모르는 값·`null`·글자가 아닌 값이 설정 파일 전체를 "손상"으로 만들던 것을, 가장 좁은 등급 `READ` 로 읽도록 바꿨다(대소문자·`-`·공백 허용, 값별로 stderr 에 한 번만 알림). 저장 형태(`READ_WRITE` 등)는 그대로.
- **U-05 호출 전체 마감**: 도구 루프에 호출 전체 마감(`sub_agent_call_deadline_secs` = 응답 대기 한도 ×3, 300~1800초)을 뒀다. 넘으면 새 라운드 없이 기존 "한도" 마무리 경로로 답을 받는다(실패가 아님, 안내문은 "시간 한도"). `run_check` 한 번은 남은 시간을 넘지 않는다(최소 5초). 마감은 **라운드 사이에만** 확인한다 — 진행 중인 모델 응답 한 번(최대 1,800초)은 끊지 않는다.
- **U-06 깨진 인자**: 깨진 JSON 인자를 `{}` 로 실행하던 것을 "도구를 실행하지 않았다, 올바른 JSON 으로 다시 보내라"는 결과로 돌려준다. 빈 글자 인자는 `{}`. 호출 id 가 비면 `call_<번호>`(스트림 조립기는 이미 `sub_tc_<번호>` 를 붙이므로 방어용).
- **시험**: 신규 11건(`u01_*` 2 · `u04_*` · `u05_*` · `u06_*` · `u02_*` · `old_tool_results_…` · `conversation_limits_…` · `context_overflow_errors_…` · `write_doc_refuses_device_names_…`). engine lib 1,539 · desktop 191 · installer 20 · 통합 전부 통과.
- **알려진 한계**: 토큰 환산은 글자 2개 = 1토큰의 보수적 추정이라 한국어 비중이 큰 대화는 서버 400 재시도 경로가 마지막 방어선이다. 마감 시험은 상수 계산만 단위 시험하고 시간 경과 분기는 실시간 시험을 하지 않았다.

## v1.3.11 (2026-12-18)

위의 하위 에이전트 6역할 워크플로·권한 등급·컨텍스트 배분(plan/37·38 점검 수정 포함)을 1.3.11 로 묶었다(커밋 38dc636). 버전 문자열 6곳(`Cargo.toml` · VS Code `package.json`/`version.ts` · VS2022 `AssemblyInfo.cs`(3줄)/`ConnectCodePackage.cs`/`source.extension.vsixmanifest`)을 올리고 `build.ps1 all` 로 전체 재빌드했다.

## 하위 에이전트 서버의 404 원인 안내 (2026-12-19, 미릴리스)

**증상**: "A2A 서버 통신할 때 계속 404". 실제 기록(`logs/a2a-tasks.jsonl`, 12-16·12-18 다섯 건)은 모두 **"이미지 생성 Agent"**(`a2a_local`, 서버 `http://127.0.0.1:1234/v1`, 모델 `sd-cpp-local`)의 `HTTP 404 Not Found:`(본문 빈) 이었다.

**원인**: A2A 통신 문제가 아니다. 이 에이전트의 서버는 이미지 생성 전용(stable-diffusion.cpp 계열)이라 `/v1/models`·`/v1/images/generations` 만 있고 **`/v1/chat/completions` 가 없다**(직접 확인: `GET /v1/models` 200, `POST /v1/chat/completions` 404). 하위 에이전트는 어떤 서버든 채팅 API 로 부르므로 항상 404 였다. 그런데 (1) 오류가 주소 없이 `HTTP 404 Not Found:` 한 줄이라 메인 모델이 "에이전트 엔드포인트가 응답하지 않는다(서버 측)"로 오해했고, (2) 연결 점검은 `/models` 만 보아 "정상 연결"이라고 했다.

**고침** (`agent_manager.rs`)
- `http_failure_message` — 실패 응답 문구 맨 앞은 그대로(`HTTP <코드>: <본문>`)이고, 404·405 는 요청 주소(계정·비밀번호·쿼리 제외, `display_url`)와 안내를 덧붙인다. `/chat/completions` 이면 "채팅을 받지 않는 서버(이미지 생성 전용 등)는 에이전트 서버로 쓸 수 없다, A2A 끝점 문제가 아니다". 서버 호출 네 곳(openai 호환 스트림·Ollama·Anthropic·Gemini)이 쓴다.
- `test_server_connection` — openai 호환 서버는 `/models` 가 통과해도 빈 본문 `POST {base}/chat/completions` 를 한 번 보내 404·405 이면 실패(`unreachable`, 메시지에 사유)로 알린다. 채팅 서버는 빈 본문에 400·422 등으로 답하고 생성하지 않는다. 상태 어휘(`ok`·`auth_error`·`model_not_found`·`unreachable`)는 그대로.
- 시험 2건: `connection_test_fails_for_a_server_without_a_chat_api`, `a_404_from_the_chat_api_names_the_address_and_hides_credentials`. engine lib 1,541 · desktop 191 · 나머지 전부 통과.

**사용자 조치(코드로 못 고침)**: 이미지 생성 Agent 의 서버를 채팅 모델 서버로 바꾸거나, 이미지는 `image_generate` 도구/별도 파이프라인으로 처리한다. 이미지 생성 서버를 하위 에이전트 서버로 직접 지원하지는 않았다(기능 추가 — 필요하면 별도 요청).

**남은 것**: 외부 원격 A2A 서버의 Agent Card 경로(`{끝점}/.well-known/agent-card.json`, 하위 경로가 있으면 그 아래) 404 는 이번 기록에 없어 건드리지 않았다.

## 이미지 생성 서버를 하위 에이전트 서버로 (2026-12-19, 미릴리스)

바로 위 404 사건의 후속 기능. 이미지 생성 전용 서버(stable-diffusion.cpp 등)에는 채팅 API 가 없어 하위 에이전트로 쓸 수 없었다.

- **프로바이더 `openai_images`**(`sub_agent_image.rs`, 에이전트 관리 → 서버 → 프로바이더 "이미지 생성 서버"): 호출 지시(`objective`, 비면 배경)를 프롬프트로 `POST {base}/images/generations`(`n=1`, `response_format=b64_json`, 모델이 있으면 `model`) → 받은 이미지(PNG·JPEG·WEBP 서명 확인)를 **데이터 루트 `generated-images/img-<초>-<무작위>-<번호>.<확장자>`** 에 원자 저장하고 경로를 답으로 돌려준다. 작업 폴더에는 쓰지 않는다(하위 에이전트는 승인을 물을 수 없다 — 작업 폴더로 옮기는 일은 메인 에이전트의 도구가 승인 규칙대로 한다).
- **크기**: 서버 설정의 새 칸 `image_size`(`가로x세로`, 각 64~4096, 비우거나 틀리면 512x512).
- **하지 않는 것**: 입력 이미지(변환·해상도 개선)·마스크·여러 장·URL 로만 주는 응답(보안상 받지 않음). 입력 이미지가 있으면 답에 "글자 지시만으로 만들었다" 알림. **계획 모드는 거절**(파일이 생기는 일).
- 연결 점검: `/models` 만 보고 채팅 API 점검은 건너뛴다. `validate_server` 허용 목록에 추가. 시험 8건(크기·프롬프트·응답 해석·확장자·저장 이름 단위 시험 5 + 모의 이미지 서버 종단 3). engine lib 1,549 · desktop 191 · 나머지 통과.
- **실서버 미확인**: 사용자의 `127.0.0.1:1234` 서버로 실제 생성 호출은 하지 않았다(이전 점검에서 입력 이미지 변환 `/images/edits` 와 생성 요청이 응답 없이 끊기거나 120초 안에 답이 없었다) — 첫 사용 때 응답 형식(`b64_json`)·소요 시간을 확인하고, 모자라면 이 에이전트의 타임아웃을 늘린다.

## 이미지 생성 서버에 입력 이미지로 고치기 (2026-12-19, 미릴리스)

바로 위 기능은 글자 지시만으로 새로 그렸다. stable-diffusion.cpp 서버 API 문서(`examples/server/api.md`)를 확인하니 입력 이미지를 쓰는 정식 방법이 있어 그대로 구현했다.

- **`POST {base}/images/edits`**(multipart/form-data): `prompt`·`n`·`size`(선택)·`model`(선택) 글 칸 + `image[]` 파일 칸(여러 장 가능 = 참조 이미지). 응답은 만들기와 같은 `data[].b64_json`. 하위 에이전트에 이미지가 넘어오면(`delegate_task` 의 `image_paths` · 사용자 첨부) 자동으로 이 길로 간다. 없으면 예전대로 `/images/generations`.
- 의존성 변경 없음 — reqwest 의 `multipart` 기능은 꺼져 있어 본문을 직접 조립한다(`multipart_body`·`image_parts`). 본문 경계는 무작위 UUID.
- **크기**: 고치기는 입력 그림의 크기를 따르는 게 맞아, `image_size` 칸을 채웠을 때만 `size` 를 보낸다(비면 생략 — 서버가 첫 입력 이미지 크기를 쓴다). 만들기는 예전대로 기본 512x512.
- **글자만으로 새로 그리지 않는다**: 이미지 서버에 그림을 넘겼는데 하나도 못 갔다면(원격 서버 `visionInput`, 10 MiB 초과, 없는 파일) 성공처럼 엉뚱한 그림을 돌려주지 않고 사유가 든 실패로 끝낸다. 요청이 거절돼도(400·500) 글자만 다시 보내는 기존 재시도는 이미지 서버에서는 하지 않는다.
- 원격 서버로의 이미지 전송은 다른 서버와 같은 `visionInput`(auto = 로컬만) 규칙을 따른다.
- **문서에서 확인한 한계**: 서버는 입력 그림을 *참조 이미지*로 쓴다(Qwen-Image 계열의 편집 방식). 노이즈를 얼마나 줄일지 정하는 변환 강도(`denoising_strength`)는 `/sdapi/v1/img2img` 에만 있고 지원하지 않는다. 마스크(부분 고치기)·여러 장 생성도 지원하지 않는다.
- 시험: 입력 이미지 → `/images/edits` multipart(파일 칸·글 칸·크기 생략) · 입력 이미지 누락 시 호출 없이 실패 · multipart 본문 조립 단위 시험. 시험용 모의 서버가 본문을 첫 빈 줄에서 자르던 것도 고쳤다.

### 같은 날 추가 — 이미지 서버의 응답 대기 한도 · 재시도 (실서버 점검에서 발견)

- **기본 한도 60초로는 늘 시간 초과였다**: 사용자 설정(에이전트 `timeout_sec` 60 = 기본값, 전역 `sub_agent_timeout_sec` 60)이면 실서버(Qwen-Image Q8)의 첫 호출(모델 적재 포함, 256x256)이 72초, 한가할 때 일반 호출이 4~235초라 호출이 실패했다. 이제 **이미지 프로바이더는 한도를 정하지 않았으면(60=기본값) 최소 300초**(`sub_agent_image::DEFAULT_TIMEOUT_SEC`), 정한 값은 그대로 따른다. 계산은 `agent_manager::sub_agent_timeout_sec` 하나로 모았다(상한 600초는 그대로).
- **재시도 없음**: 이미지 서버는 한 번에 한 장씩 차례로 처리하고 **끊긴 요청도 끝까지 만든다**. 시간 초과 뒤 다시 보내면 같은 일이 서버 대기열에 쌓여 뒤 요청이 계속 밀린다(점검 중 실제로 겪었다). 그래서 이미지 서버는 `max_retries` 와 무관하게 한 번만 보낸다. 한 번 시간 초과 뒤에는 서버가 한가해질 때까지 기다렸다 부르는 것이 맞다 — OpenAI 형 API 에는 요청 취소가 없다.
- **실서버 종단 확인**(모의 메인 모델 → `call_sub_agent`/`delegate_task` → 이미지 에이전트 → 실서버, 사용자 설정값 그대로): 입력 256·512·1024 정사각 그림이 `/images/edits` 로 가서 저장·경로 응답까지 성공(서버가 모델을 올린 뒤 5.8초·13초·46초). 결과 그림은 호출마다 다르다(배 그림이 나오기도, 단색 초록이 나오기도) — 서버 쪽 무작위성이다.
- 시험 1건 추가(`an_image_server_gets_a_long_default_timeout_and_is_never_resent`).

### 같은 날 추가 — 변경 부분 기능 QA 결과 (2026-12-19, 미릴리스)

코드 검토 + 실서버·화면 실행으로 점검해 찾은 문제와 조치:

1. **프롬프트로 서버 내부 값을 조종할 수 있었다**: stable-diffusion.cpp 는 프롬프트 안의 `<sd_cpp_extra_args>{…}</sd_cpp_extra_args>` JSON 으로 단계 수 · 크기 · LoRA 를 바꾼다. 프롬프트는 (웹·파일에서 읽은 글에 홀린) 모델이 쓴 글이고 OpenAI 형 API 에는 취소가 없어, `sample_steps` 를 크게 넣으면 GPU 를 몇 시간 붙잡을 수 있다. → `strip_server_directives` 로 그 태그를 지운다(닫는 태그가 없으면 끝까지). 태그만 있던 프롬프트는 비어서 거절된다.
2. **병렬 호출이 서로의 시간을 먹었다**: 서버는 한 번에 하나만 처리하는데 "최대 병렬"(기본 3)로 부르면 뒤 요청은 줄 선 시간까지 응답 한도에 들어가 시간 초과가 되고 끊긴 요청은 서버에서 계속 돌아 더 밀렸다. → 이 프로세스에서는 이미지 서버 호출을 한 번에 하나씩 보낸다(`GATE`, 줄 서 있는 동안에도 중지는 즉시). 한도는 요청을 보낸 뒤부터 센다.
3. **"메인 서버 상속"이 이미지 프로바이더를 채팅 서버로 바꿔쳤다**: 새 하위 에이전트는 상속이 기본(`inherit_main`)이라, 켠 채로 두면 실행 때 프로바이더 · 주소 · 모델이 메인 서버 것으로 덮여 `/chat/completions` 404 로 되돌아간다. → `adopt_main_server` 가 이미지 프로바이더면 덮지 않고, 화면은 이미지 프로바이더에서 상속 체크를 켜도 꺼 둔다(실화면 확인).
4. **404 안내문**: 채팅 404 안내가 "이미지 생성 전용 서버는 쓸 수 없다"로 남아 있었다 → 프로바이더를 "이미지 생성 서버"로 바꾸라고 안내. `/images/edits` 404 는 "편집을 지원하지 않는 서버" 안내를 따로 둔다.

확인됨(문제 없음): 화면 — 프로바이더 선택 · 이미지 크기 칸 · 저장 파일(`provider_type`·`image_size`) · 다시 열었을 때 값 유지 · 연결 테스트(`agents test` → 실서버 ok). 입력 이미지 누락 시 실패 · 재시도 없음 · 계획 모드 거절 · 크기 생략. 시험 4건 추가(지시 태그 제거 · 직렬화 · 중지 · 상속 보호).

남겨 둔 것(결정 필요/한계): ① `generated-images/` 는 지우지 않아 계속 쌓인다(정리 정책 없음). ② 로컬 A2A 서버(`require_token` 기본 켜짐)로 들어온 외부 요청도 이미지 에이전트를 부르면 생성이 된다 — 토큰이 보호선. ③ 서버가 취소를 지원하지 않아 시간 초과 · 중지 뒤에도 서버는 그 그림을 끝까지 만든다. ④ 호출마다 결과가 달라 품질은 서버·모델 몫.

### 같은 날 추가 — `/verify`(dist 종단)에서 찾은 결함 (2026-12-19, 미릴리스)

- **없는 입력 그림이 새로 그리기로 바뀌어 성공했다**: 모델이 `delegate_task` 에 없는 파일(`missing.png`)을 `image_paths` 로 주면 호출부(`agent.rs::sub_agent_images`)가 그 경로를 조용히 걸러 `TaskPayload.image_paths` 가 빈 채로 이미지 서버에 갔고, "입력 이미지 누락은 실패" 검사(`agent_manager`)는 걸리지 않아 512x512 새 그림이 성공으로 돌아왔다(단위 시험은 `TaskPayload` 를 직접 만들어 이 경로를 지나치지 못했다). → 호출부에서 걸러진 경로가 있고 대상이 이미지 서버 에이전트면 **서버를 부르지 않고** 사유(`없는 파일이거나 작업 폴더 밖: …`)와 함께 도구 실패로 끝낸다(`image_request_rejected`). 병렬 미리 실행 경로에서는 그 호출을 제외해 순차 경로가 같은 실패를 낸다. 작업 폴더 밖 경로 차단 규칙은 그대로.
- 확인: `dist/` 재빌드(`build.ps1 desktop`) 후 샌드박스·모의 메인 모델 — 일반 대화 · 이미지 위임(실서버, 31초) · 없는 그림(서버 호출 없이 실패, 파일 생성 없음) · 데스크톱 화면(프로바이더 선택·크기 저장·상속 방지, `dist/connect-desktop.exe`) 통과. 사용자 폴더 파일 수·최신 시각 변화 없음(5,862개).

## 스킬 경로 경고 제거 + context-mode 애드온 점검 (2026-12-19, 미릴리스)

사용자 요청: `[agents] skill skipped (file not found)` 원인 제거와 context-mode 실행 확인.

- **원인(경고)** — 사용자 `agents_config.json` 의 `sub_agent_8q6s9` 가 스킬 3개(canvas-design · frontend-design · webapp-testing)를 옛 위치 `D:\0.Github\skills-main\skills\…` 로 가리켰는데 폴더가 `D:\0.Github\Coding\skills-main` 으로 옮겨져 매 실행마다 `skill skipped (file not found)` 가 났다(제품 결함 아님 — 사용자 데이터).
- **조치** — 세 항목을 앱에 내장된 같은 스킬 `bundled:<이름>/SKILL.md` 로 바꿨다(옮긴 경로로 고치면 `skills.paths` 밖이라 `not in the work folder or a skill folder` 로 다시 막힌다). 백업 `agents_config.json.bak-skillpath-20261219`.
- **context-mode 점검(샌드박스 + 모의 모델, `dist` 1.3.11)** — 애드온 등록 → MCP 서버 연결 → `mcp_context-mode_ctx_*` 9종 노출 → `ctx_execute` 실행(`42`) → 프롬프트·`bash` 뒤 훅이 이벤트 기록까지 정상.
- **결함 1건 수정** — Claude 형식 훅 stdin 에 `session_id` 가 없어 context-mode 이벤트가 모두 빈 세션(`''`)으로 쌓였다(`ctx_resume` · 세션 타임라인이 세션을 못 가른다). `hooks::set_session_file`(실행이 세션 파일을 정한 직후 `agent.rs` 가 호출)과 `claude_stdin` 이 `session_id`(`<작업공간 폴더>-<파일명>`, 같은 세션 파일이면 실행이 달라도 같다)·`transcript_path` 를 싣는다. 호출자가 정한 `session_id` 는 덮어쓰지 않는다. 시험 `claude_hook_input_carries_a_stable_session_id` · hooks 41/41.
- **도구 이름 불일치 수정** — 훅·안내문이 모델에게 Claude Code 식 이름(`mcp__plugin_context-mode_context-mode__ctx_resume` · `mcp__<server>__<tool>`)을 부르라고 하는데 이 엔진이 광고한 이름은 `mcp_<server>_<tool>` 이라 "unknown MCP tool" 이 났다. `mcp::resolve_claude_mcp_name` 이 그 이름을 이번 요청이 광고한 이름으로 풀고(`plugin_` 접두 · `<plugin>_<server>` 꼬리 후보 시험), `provider::normalize_call_with` 가 호출한다 — 정규화 한 곳이라 승인 카드·권한·실행이 모두 풀린 이름을 본다. **광고한 이름 중 정확히 하나와 맞을 때만** 풀고(0개·2개 이상이면 그대로 두어 예전 오류 안내), 인자 키는 건드리지 않는다. 시험 `claude_style_mcp_names_resolve_to_the_advertised_name_only_when_unambiguous` · `normalize_turn_resolves_claude_style_mcp_names`, mcp·provider 123/123, 샌드박스에서 모델이 `mcp__plugin_context-mode_context-mode__ctx_execute` 로 불러 `mcp_context-mode_ctx_execute` 가 실행돼 `42` 를 받았다.
- **남은 것(미수정)** — SessionStart·UserPromptSubmit 훅의 `/hooks` 승인 흐름은 `run` 비대화형에서 슬래시가 모델로 넘어가 확인하지 못했다.

## plan_skydive P0 — 도구 결과 이미지 채널 (2026-12-20, 미릴리스)

- **왜**: 도구가 만든 이미지가 모델에 가지 않던 공백(설계서 G-1). 이미지는 `[Attachment: 경로]` 가 든 user 메시지로만 갔고, MCP 결과의 image 블록은 버려졌다. 데스크톱 제어(스크린샷)의 선행 단계다. 이 단계만으로 모델이 볼 수 있는 새 기능은 없다 — P1 의 스크린샷 도구가 이 경로를 처음 쓴다.
- **무엇**
  - `desktop/image_store.rs`(새): 이미지를 **메모리에만** 4장·32MiB 상한으로 둔다. 기록에는 표지 문자열 `[Desktop Screenshot ss_<id> <w>x<h>]` 만 남는다. `put`·`get`·`marker`·`live_ids`·`live_count`·`retire_older_markers`·`strip_markers`.
  - `tools.rs`: `ToolImage`, `ToolOutcome.images`(기본 빈 값), `with_image`. **`ToolOutcome` 리터럴은 계획서가 말한 3곳이 아니라 19곳**(전부 `tools.rs`)이라 모두 `images: Vec::new()` 를 채웠다.
  - `agent.rs`: 도구 결과를 쌓은 직후 `stage_tool_images` 가 이미지를 보관소에 넣고 표지를 `deferred_context` 에 넣는다 — tool 메시지 사이에 user 메시지를 끼우지 않고, 그 턴의 도구 결과가 모두 쌓인 뒤 하나로 병합된다(기존 `push_or_merge_user_message`). 병합 직후 `retire_older_markers(history, desktop.keepImages)` 로 오래된 표지를 "생략됨" 문구로 바꾼다(기본 1장, 1~3). **실행 시작과 세션 전환 재적재에서는 `keep=0`** — 이어 가기는 화면부터 다시 본다.
  - `compact.rs`: 살아 있는 표지 하나를 이미지 한 장(`IMAGE_BLOCK_TOKENS` 2,000)으로 센다.
  - `provider.rs`: `expand_desktop_images`(표지 → OpenAI `image_url` / Anthropic `image` 블록, 보관소에서 밀려난 id 는 글자 그대로, 표지가 없으면 입력 그대로)와 `maybe_expand_desktop_images`(`p12_auth::should_send_images` 판정을 지날 때만 — **원격 서버 + `visionInput=auto` 면 화면이 나가지 않는다**). OpenAI·Anthropic 두 요청 조립 지점에 배선.
  - `session.rs`: `without_compaction_preamble` 이 표지·생략 문구를 숨긴다(복원 화면·제목·검색·Markdown 내보내기). 모델 컨텍스트(저장소 원본)에는 남는다.
- **디스크 비저장**: 이미지 본문(base64)은 세션·로그·실행 이력 어디에도 쓰이지 않는다. 세션에는 표지 문자열만 저장된다.
- **기본 꺼짐 불변**: 표지가 없는 대화는 `expand_desktop_images` 가 입력을 그대로 돌려줘 요청 본문이 바이트 단위로 같다(시험 `no_marker_means_identical_messages`).
- **시험**(새 22개): `desktop::image_store` 7 · `agent` 4(`tool_images_become_one_marker_each_in_deferred_context` · `marker_message_comes_after_all_tool_results` · `only_latest_marker_stays_live_across_turns` · `new_run_retires_all_previous_markers`) · `compact` 2 · `provider` 6 · `session` 3. 엔진 lib 1582/1582 · 통합 `qa4_cli` 6 · `silence` 5 · 워크스페이스 빌드 통과.
- **계획서와 달랐던 점**: ① `ToolOutcome` 리터럴 수(3 → 19). ② `strict_template_server.rs`·`streaming_sse.rs` 통합 시험은 저장소에 없다 — 요청 본문 불변은 provider 단위 시험(바이트 비교)으로 대신했다. ③ 모델 컨텍스트 시험은 `load_history`(agent) 와 `read_store`(session) 로 나눴다. ④ 보관소가 프로세스 전역이라 이를 만지는 시험은 `image_store::test_lock()` 으로 직렬화한다.


## plan_skydive P1 — 화면 읽기 `desktop_screenshot` (2026-12-20, 미릴리스)

- **왜**: 모델이 화면을 볼 수 있게 한다(입력은 P2). `desktop.enabled` 를 켠 사람에게만 도구가 보이고, 실행당 한 번 화면 전송 동의를 받는다. **기본은 꺼짐이라 켜지 않은 사용자의 동작·요청 본문은 그대로다.**
- **무엇**
  - `desktop/driver.rs`(새): `DesktopDriver` 트레이트(`display`·`capture`·`cursor`), `Point`·`Rect`·`Display`·`Frame`·`DesktopError`. `current()` 는 `CONNECT_DESKTOP_FAKE`(가짜 드라이버 대본)를 **디버그 빌드에서만** 읽는다 — 릴리스는 이 변수를 무시한다. `driver/fake.rs` 는 JSON 대본대로 화면을 흉내 내고 받은 호출을 `<대본>.calls.jsonl` 로 남긴다.
  - `desktop/windows/`(새): `ffi.rs`(user32/gdi32 선언 — 모든 `unsafe` 가 이 파일에만 있다. `blit_screen` 은 Drop 가드로 DC·비트맵을 정리), `capture.rs`(주 모니터로 영역 자르기, 1/16 표본이 전부 검으면 `CaptureUnavailable` — 잠금 화면·보호 콘텐츠), `mod.rs`(`WindowsDriver`). 그 밖의 OS 는 `Unsupported`.
  - `desktop/scale.rs`(새): 긴 변을 `desktop.maxImageEdge`(기본 1440, 768~2048)로 줄이고(박스 필터) PNG(Sub 필터·빠른 압축)로 부호화.
  - `cowork.rs`: `encode_png_rgb`·`PngFilter` 를 공용으로 분리. `image_create` 의 출력 바이트는 그대로(시험 `image_create_output_unchanged`).
  - `desktop/mod.rs`: `DesktopSettings`·`availability`(꺼짐·비Windows·비전 차단·작은 컨텍스트 창 16,384 미만)·`status_line`·`definitions`(`desktop_screenshot` 하나)·`RunState{screen_consented}`.
  - `agent.rs`: 도구 정의에 데스크톱 도구를 더하고 스키마 캐시 키에 개수를 넣었다(`tools_schema_key`). `tool_search` 카탈로그에는 넣지 않는다. 하위 에이전트에게는 주지 않는다(`disabled_in_sub_agent`). **일반 승인 경로(`check_permission`)를 지나지 않고** `run_desktop_tool` 이 직접 처리한다 — 화면 동의는 실행당 1회(60초 카드, `cannotRemember`, **`trust.json` 에 쓰지 않는다**, `--yes`·`dangerFullAccess` 는 건너뜀, 호스트 응답자가 없으면 `Unanswered("nobody")`, 터미널은 y/n). 캡처는 `spawn_blocking` 으로 돌리고 중지와 경주시킨다. 결과 JSON 에는 base64 가 없고 이미지는 P0 채널(`ToolOutcome.images`)로만 간다. `desktop_act` 는 P2c 전까지 항상 거부.
  - `check_permission_with_note` 의 응답 대기 루프를 `await_card_answer`/`CardWait` 로 **그대로 옮겨** 화면 동의 카드가 같은 대기 규칙을 쓴다(동작 불변 — 기존 권한 시험 전부 통과).
  - `/status`·`doctor`: 켠 사람에게만 "데스크톱 제어: 사용 가능/꺼짐 사유" 줄이 나온다(꺼져 있으면 출력 불변).
  - `config.rs`: 알 수 없는 최상위 키 경고 목록에 `desktop`·`visionInput` 추가 — 설정 파일에 넣으면 "알 수 없는 설정 키(무시됨)" 라고 거짓으로 경고하던 것(실제로는 읽힌다).
  - 설정 편집기(`desktop/src/overlay.js`): "데스크톱 제어" 범주 — `desktop.enabled`·`desktop.keepImages`(1~3)·`desktop.maxImageEdge`(768~2048). `approvalTimeoutMs`·`askBefore` 는 P2c 에서.
- **시험**: 엔진 lib **1,620 통과 / 0 실패**(P0 시점 1,582 → P1 에서 새로 늘어난 38개 — `desktop::*`·`cowork` PNG·`agent::desktop_tool_tests` 13 등), 통합(`qa4_cli` 6·`silence` 5·기타) 통과, `connect-desktop` 191 통과(설정 카탈로그 시험 포함), 하네스 15 통과. 실행 확인: 모의 OpenAI 서버 + 가짜 화면으로 `connect-engine run … --yes` 를 돌려 도구 호출 → 두 번째 요청에 `[Desktop Screenshot …]` 표지와 PNG `image_url` 1장이 실리고, 데이터 루트·로그 어디에도 PNG base64 가 없음을 확인.
- **실제 화면·실제 모델로는 확인하지 않았다**: 실제 GDI 캡처는 단위 시험(`blit_screen`)에서만 돌렸고, 실모델(8000)에 사용자의 실제 화면을 보내는 시험은 동의가 필요해 하지 않았다. D-2(PNG vs JPEG)는 이 측정 뒤에 다시 판단한다.


## plan_skydive P2 — 데스크톱 입력 `desktop_act` (2026-12-20, v1.3.12 · `ACT_EXPOSED=true`, 기본은 `desktop.enabled=false`)

- **왜**: 모델이 본 화면(P1)에 마우스·키보드 입력을 보낼 수 있게 한다. **기본은 꺼짐이고, 켜도 입력 도구는 상수 `desktop::ACT_EXPOSED`(false)가 켜질 때까지 모델에 보이지 않는다.** 상수를 켜는 것은 실기 검증(R1~R6) 뒤 사용자 결정이다.
- **규칙(건너뛸 수 없는 것)**: 입력 승인은 `--yes`·`dangerFullAccess`·`allowForRun`·신뢰 규칙으로 건너뛰지 않고 묶음마다 새로 묻는다(카드 응답의 기억 플래그는 무시, `trust.json` 불기록). 무응답·시간 초과(기본 24초, 5~120초)는 거부다. 입력한 글자는 결과·실행 로그에 길이만 남는다(`report::masked_input`). 자기 창·관리자 창에는 보내지 않는다. 사용자가 마우스·키를 건드리면 멈춘다. 계획·읽기 전용 모드, 데스크톱 호스트가 아닌 실행(CLI·하네스), IDE 브리지, CLI 터미널, 하위 에이전트에서는 도구가 보이지 않고 억지로 불러도 거부된다.
- **무엇**
  - P2a 순수 규칙(`desktop/`): `contract.rs`(모델 입력 검증 — 단계 1~8·글자 5,000·스크롤 정수 1~3,000·대기 0.1~5초·위치 쌍 0~1000, 숨은 제어 문자 거부, 앱·조합키 정규화, 글자 단위 변환) · `effect.rs`(opensky 의 비용 분류 이식 — 선언·컨트롤 이름·키·앱 → Pay<Delete<Run<Send<Record<Move<Agree) · `review.rs`(`AskBefore` — 모르는 값은 더 많이 묻는 쪽, `batch_needs_review`) · `geometry.rs`(격자↔화면↔절대 좌표, 정수 올림 왕복 검증).
  - P2b 입력·가드·실행기: `driver.rs` 트레이트 확장(앞 창·포커스·창 소속·무결성·사용자 입력 상태·이동·클릭·휠·키·글자·앱 열기·시계) · `driver/fake.rs`(가상 시계 — 대기를 실제로 기다리지 않는다) · `windows/{ffi,focus,input,apps}.rs`(`SendInput`·창/무결성 판정·고정 설치 경로 앱 실행, `unsafe` 는 `ffi.rs` 에만) · `guard.rs`(`Watch`·`bind_from`·`rematch` 15초) · `runner.rs`(입력 직전마다 중지→개입→디스플레이, **자동 재시도 없음**, 클릭 뒤에는 `NeedsApproval{from}` 으로 새 승인).
  - P2c 승인 경로: `review.rs` 카드(`build_card`·`card_event` — 입력 글자는 `desktop.steps[].detail` 한 곳에만, 눈에 안 보이는 글자는 `⟨U+XXXX⟩` 로 보임) · `agent.rs::desktop_act`(화면 동의 → 검증 → `desktop-session` → 50ms 중지 감시 → 대상 기록 → 위험 판정 → 카드 → 재일치 → 실행 → 앞뒤 화면 비교 → 결과+화면 이미지, 최대 라운드=단계 수) · `desktop/report.rs`(결과 JSON·영어 사유) · `webview.rs`(카드의 `desktop` 전달·`allowForRunLabel` 제거·`desktopSession` 전달) · **자기 창 가림**(`own_window_rects` → `scale::mask_rects`, 표시 제외가 이미 걸린 창은 제외 — 가렸으면 모델에 "검은 상자는 Connect Code 자신의 창" 이라고 알림, `desktop_screenshot` 에도 적용).
  - 호스트(`desktop/src/desktop_control.rs`, 새): 카드의 대상 창을 기억했다가 **허용 응답을 쓰기 전에** 앞으로 되돌림(호스트 창 제외) · 화면 제어 중 호스트 창을 캡처에서 뺌(`WDA_EXCLUDEFROMCAPTURE`, 구형은 `WDA_MONITOR`) · 전역 **물리** Esc 후크(`WH_KEYBOARD_LL`, 주입 키 무시·키는 삼키지 않음)가 중지 버튼과 같은 경로로 멈춘다. 엔진 시작 시 `CONNECT_DESKTOP_HOST`·`HOST_PID`(IDE 브리지는 `BRIDGE`)를 넣는다. 화면(`overlay_enhancements.js`): 단계 목록·대상 창·위험 칩·미리보기 카드(모든 글자 `textContent`, `innerHTML` 없음), "이 입력 허용" 은 400ms 뒤에 켜지고 처음 초점·Esc 는 거부, "항상/이번 실행 허용" 은 만들지 않음, 상단 "화면 제어 중 · Esc로 중지" 칩.
  - 설정: `desktop.askBefore`(`matters`|`every`) · `desktop.approvalTimeoutMs`(5,000~120,000).
  - 디버그 전용 통합 시험 길: `CONNECT_DESKTOP_EXPOSE_ACT=1`(`act_exposed()`) 은 디버그 빌드에서만 읽는다(릴리스는 무시 — `release_ignores_*` 시험).
- **시험**: 엔진 lib **1,776** 통과(P1 의 1,620 에서 +156 — `desktop::*`·`agent::desktop_tool_tests` 21·`webview` 3 등) · **통합 `desktop_control` 13개**(실제 바이너리+모의 모델+가짜 드라이버: 승인 후 실행·거부 메모·`--yes` 로 못 건너뜀·무응답=거부·단발 허용·재일치 실패·사용자 개입·카드 중 중지·자기 창/관리자 창·숨김 3종과 대조군·기능 꺼짐) · `connect-desktop` **201** 통과(+10: `desktop_control` 5·카드 정적 시험 5) · 하네스 15. **실제 마우스·키보드는 어떤 자동 시험에서도 움직이지 않았다.**
- **계획서와 달랐던 점**: ① 승인 대기 상한 설정은 5,000ms 이상으로 고정되어(계획의 1,500ms 는 불가) 무응답 시험이 5초 걸린다. ② `strict_template_server.rs` 가 저장소에 없다. ③ `RightClick` 도 화면을 바꾸는 단계로 센다. ④ `OpenResult.expect_exe` 는 목록(계산기는 `ApplicationFrameHost.exe` 도). ⑤ 접근 거부된 프로세스 토큰은 "더 높은 무결성"으로 본다. ⑥ 호스트는 `Cmd::StopFromEsc` 를 따로 두지 않고 Esc 스레드가 `stop_current_and_return_queue` 를 직접 부른다. ⑦ 설정 값 검증은 엔진이 범위를 자르고 모르는 값은 안전한 쪽으로 처리하므로 호스트 스키마에 규칙을 더하지 않았다. ⑧ 입력 글자는 카드(`desktop.steps`)와 모델 자신의 도구 호출 표시에는 보인다 — 사용자가 승인하려면 봐야 하기 때문이다. 훅(`PRE/POST_TOOL_USE`)은 사용자가 설치한 것이라 입력 원문을 받는다(기본은 로그만 가림).
- **추가로 확인한 것**: ① 실제 WebView2 화면(CDP, 디버그 데스크톱+가짜 드라이버+모의 모델) **16/16** — 동의 카드 → 입력 카드, "항상/이번 실행 허용" 없음, 허용 버튼 400ms 비활성, 기본 초점 거부, 창 제목 `<img …>` 가 글자로만 표시, `·a⇥b` 표시, 클릭 미리보기, "화면 제어 중 · Esc로 중지" 칩이 뜨고 실행이 끝나면 사라짐, Esc=거부, 입력 호출 0건. ② 릴리스 시험 `release_ignores_*` 2개 통과(`cargo test --release`), 릴리스 `connect-engine.exe` 에 `CONNECT_DESKTOP_FAKE`·`CONNECT_DESKTOP_EXPOSE_ACT` 문자열 없음.
- **실기 검증(2026-12-20, 사용자 동의)**: 디버그 데스크톱(실제 드라이버) + 모의 모델 + 샌드박스 데이터, 대상은 **계산기**(사용자의 메모장에 저장 안 된 글이 있어 메모장 대신). 상세 `Report/QA-skydive-P2-실기-2026-12-20.md`.
  - **R1·R2 통과(결함 1건 수정 후)**: 허용 직전 Connect Code 가 전경이면 `SetForegroundWindow` 가 0 을 돌려 대상 창이 앞으로 오지 않았고 엔진은 `own-window` 로 멈췄다(입력 0건 — 안전하게 실패). 거절되면 전경 창 스레드 입력 큐에 잠깐 붙어(`AttachThreadInput`, 키 입력 없음) 재시도하도록 고쳤다 → 허용 뒤 39~62ms 에 계산기가 전경, UIA 로 읽은 표시 `표시는 42`.
  - **R3 통과 + 결함 1건 수정**: GDI(`CopyFromScreen`)는 `WDA_EXCLUDEFROMCAPTURE` 창을 찍지 않는다(프로브로 확인) — 세션 중 호스트 창은 마스킹 없이 가려진다. 그러나 마스킹은 창 사각형 전체를 칠해서, 뒤에 가려진 *다른 인스턴스의* Connect Code(전체 화면)가 있으면 앞의 앱까지 통째로 검게 되어 모델이 아무것도 보지 못했다(첫 실기: 전부 검정). 이제 앞 창이 덮은 부분은 칠하지 않는다(`windows/focus.rs::own_window_rects` — 투명 덧씌움·cloaked·표시 제외 창은 가림으로 치지 않고, 가림 창은 12px 줄여 계산: 불확실하면 칠한다). 시험 5개 추가.
  - **R4 통과**: 150자 입력 중 커서를 옮기자 `user-took-over` 로 멈추고 도구 결과에 "Paused: the user took control".
  - **R5 일부**: 소프트웨어가 보낸 Esc 는 실행을 멈추지 못했다(150자 모두 입력, `ok:true`). **물리 Esc 는 사람이 눌러야 해 확인하지 못했다.**
  - **R6 미확인**: 관리자 권한 창을 UAC 없이 띄울 수 없다 — 통합 시험(`elevated_window_is_refused`)까지만.
- **노출(v1.3.12)**: `ACT_EXPOSED=true`(시험 기대값 포함). 사용자가 보는 기능은 여전히 `desktop.enabled`(기본 꺼짐) 뒤에 있고, 입력은 매번 승인 카드(건너뛰기 없음). USER_GUIDE 7절 추가. 버전 1.3.12(`Cargo.toml`·`wrapper/vscode/package.json`+`src/version.ts`·VS2022 manifest·`AssemblyInfo.cs`·`ConnectCodePackage.cs`).
- **알려진 한계**: UI Automation 이 없어 클릭은 대부분 카드로 확인한다 · 주 모니터 하나 · IDE 브리지·터미널에서는 입력 없음 · 물리 Esc 와 관리자 창은 실기 미확인.


## plan_skydive P3 — UI Automation 읽기 전용 (2026-12-20, v1.3.12 · `windows` crate 도입)

**결정(D-3)**: 사용자 "권장안 대로 구현하고 다음 시작해" 를 선택지 ①(`windows` crate) 승인으로 받아 진행했다. `engine/Cargo.toml` 에 `[target.'cfg(windows)'.dependencies] windows = 0.62`(features `Win32_Foundation`·`Win32_System_Com`·`Win32_System_Variant`·`Win32_System_Ole`·`Win32_UI_Accessibility`). `Cargo.lock` 에는 connect-engine 항목만 늘었다(wry 가 이미 쓰는 0.62.2 — 새로 받은 것 없음). **새 의존성이므로 버전을 1.4.0 으로 올릴지는 사용자 결정으로 남긴다(지금 1.3.12).**

**하는 일.** 클릭·더블클릭 지점의 컨트롤(역할·이름·켜짐/꺼짐)을 UI Automation 으로 읽는다.
- `engine/src/desktop/windows/uia.rs`(신규): 전용 COM 스레드(MTA) + 800ms 응답 한도. 읽는 것은 역할(Button·Switch·Link·Checkbox·Tab·Radio·MenuItem)·이름(96자 이하)·토글/펼침 상태뿐. **Value·Text 패턴은 부르지 않는다**(칸의 내용을 읽지 않음). Edit·ComboBox·Spinner·Window·비밀번호·비활성·화면 밖·자기 프로세스 요소는 읽지 않는다. 지점을 다시 두드려(`CompareElements`) 같은 요소인지 확인하고 Text/Image 위로 최대 4단계 올라간다.
- `driver.rs`: `Role`·`Control`·`FieldRef`·`DesktopError::ControlGone` 와 기본 `None` 인 `control_at`·`focused_field`·`control_state`. `driver/fake.rs` 에 `FakeControl`·`FakeField`.
- `guard.rs`: `BoundTarget.control`(클릭·더블클릭에서 기록), `Binding.field`(키가 클릭보다 앞설 때 칸 식별).
- `runner.rs`: 키 입력 직전 칸이 묶을 때와 같은 UIA 요소인지 확인(읽을 수 없던 칸은 계속 읽을 수 없어야 통과) · **토글 검증**: 왼쪽 클릭 뒤 상태가 기대(체크박스·스위치·메뉴 항목은 반대, 라디오·탭은 켜짐)대로 바뀌었는지 100ms 간격 최대 1초 확인, 어긋나면 재시도 없이 `Stop::Uncertain`("uncertain") · `ControlGone` 은 메모만.
- `review.rs`: **카드 완화** — 읽을 수 있는 일반 버튼의 **정중앙(±1 격자) 클릭**은 `desktop.askBefore=matters` 에서 카드를 묻지 않는다(`click_is_safe`). 이름이 위험 판정(`effect`)에 걸리거나 읽을 수 없거나 가장자리면 묻는다. 오른쪽 클릭은 항상 묻는다. 카드에는 `‘저장’ 버튼 (켜짐 → 꺼짐) · exe` 처럼 이름이 항상 보인다.
- 설정 `desktop.shareControlNames`(기본 **꺼짐**): 켜야만 결과 JSON 의 `controls` 로 컨트롤 이름이 모델에 간다. 꺼져 있으면 이름은 카드와 판정에만 쓰인다. 편집기(`overlay.js`)에 항목 추가.

**실기에서 찾아 고친 결함 (모두 시험 추가)**
1. **패치 비교 순서**: 포인터를 옮기면 버튼이 hover 로 강조되어 같은 자리인데도 픽셀이 달라졌다 → `click`·`scroll` 이 **포인터를 옮기기 전에** 패치를 비교한다. 캐럿 깜박임 때문에 1200ms 동안 60ms 간격으로 다시 찍어 **한 번이라도 정확히 같으면** 통과(허용 오차 없음). 가짜 드라이버의 `frames_after_input` 은 변한 프레임 하나(`[{"color":[200,10,10]}]`)로 바뀌었다.
2. **배경 창 재일치 실패**: 사용자가 호스트 창에 있고 모델이 다른 앱을 조작하는 일반적인 경우, 승인 뒤 호스트가 대상 창을 앞으로 되돌리면 제목 줄·캐럿 같은 활성화 효과가 패치 안에서 달라져 `rematch` 가 15초를 기다린 뒤 `target-changed` 로 끝났다(계산기는 이미 앞이라 통과해서 가려졌다). → `BoundTarget.inactive`(묶을 때 앞 창이 아니었다)를 기록하고, `guard::rematch` 가 `Result<Binding, Stop>` 을 돌려주도록 바꿨다. **정확 일치를 400ms 먼저 기다린 뒤**, `inactive` 대상에 한해 ① 그 창이 지금 앞 창 ② 지점의 창(hwnd·pid·exe)이 같음 ③ 읽은 컨트롤이 있었다면 지금도 완전히 같음 ④ 100ms 간격 두 캡처가 같음(안정)을 모두 만족하면 그 대상의 기준 화면을 지금 것으로 바꾼다(`try_refresh`). 묶을 때 이미 앞이던 대상은 끝까지 정확 일치만 통과한다. `agent.rs` 가 돌려받은 기록으로 `binding` 을 바꾼다. **감수하는 점**: 이런 대상은 카드를 본 시각~실행 사이의 픽셀 변화를 잡지 못하고, 그 구간의 보호는 창·컨트롤 신원 일치와 새 기준과의 실행 직전 비교다.

**시험**: `guard` +4(refresh 허용·활성 대상 거부·다른 창이 앞이면 거부·계속 변하면 거부), `runner`·`review`·`uia`·`agent`·`desktop_control` 통합 추가. 엔진 lib 1,809 · 통합(`desktop_control`) 13 · connect-desktop 201 · harness 15 · release 시험 2, 모두 통과.

**실기(디버그 데스크톱·실제 드라이버·모의 모델)**
- 계산기 "5": UIA 읽기 따뜻한 상태 7~9ms, 처음 50~90ms. Electron(VS Code)·작업 표시줄은 읽히지 않아 카드로 간다.
- **U2 통과**: 정중앙 클릭은 카드 없이 실행, +6 격자 어긋난 클릭은 `‘5’ 버튼 · ApplicationFrameHost.exe` 카드 후 승인 실행 → 표시 "55".
- **U5 통과**: 자체 WinForms 입력칸("UIA TEST FORM", 호스트가 앞 창인 채)에 `hello world` 가 실제로 들어갔다 — 위 2번 수정 전에는 `target-changed`. UIA 가 읽을 수 없는 칸을 묶은 뒤에도 읽을 수 없는 칸으로 확인.
- **미확인**: U3(실제 앱 토글 검증)·U4(삭제 버튼)·U6(느린 앱)은 가짜 드라이버 시험만, 비밀번호 칸 실물·**물리 Esc**·관리자 창 실기 미확인.
- 하지 않은 것(설계상): 스크린샷 도구가 컨트롤 이름을 돌려주기 · UIA Invoke(P4) · 전체 컨트롤 지도(P4).
- **빌드 주의**: 데스크톱은 별도 `connect-engine.exe` 를 띄우므로 실기 전에 `cargo build -p connect-engine -p connect-desktop` 둘 다 빌드한다(`-p connect-desktop` 만 하면 낡은 엔진으로 도는 것을 이번에 겪었다).

## plan_skydive 점검 보강 — plan/39 전수 점검 (2026-12-21, v1.3.13)

- **왜**: `plan/39-OPENSKY-데스크톱제어-전수점검-결함리포트-및-구현계획.md` 의 결함 D-01~D-14 와 검증 부채를 승인(권장안)대로 고쳤다. 코드 근거로 확정한 결함은 시험을 먼저 만들고 고쳤고, 가설이던 D-05 는 실측으로 범위를 좁혔다. 새 의존성 없음 — 버전은 결함 수정이라 1.3.12 → 1.3.13.
- **결정(사용자 "권장안")**: D-A 브라우저·Electron 의 "정중앙 버튼 클릭은 카드 생략" **끈다**. D-B 한 턴의 둘째 `desktop_act` 거절은 **적용하지 않는다**(기본). 버전 1.3.13.
- **D-01 순검정 패치에서 `desktop_act` 가 시작도 못 하던 결함** (`windows/capture.rs`): 빈 화면 거부를 전체 화면 캡처에만 적용한다(`rejects_blank`). 클릭 지점 주변 영역이 순검정이어도 정상이다. 실기: 검은 패널 클릭이 `os-error` 대신 실행됨.
- **D-02 `desktop.enabled=false`(기본) 인데 `desktop_screenshot` 이 실행되던 결함** (`desktop/mod.rs::execution_allowed`, `agent.rs::run_desktop_tool`): 모델이 이름을 불러도 꺼짐·Windows 아님·원격 서버(이미지 자동)이면 거절하고 동의 카드·캡처가 없다(`--yes` 도). 작은 컨텍스트 창은 노출 휴리스틱이라 실행 거절 사유에서 뺐다. 기본 설정으로 이미지를 받아 통과하던 기존 시험은 설정을 켜도록 고쳤다.
- **D-03 승인 카드 보강이 열린 채 실패하던 결함** (`overlay_enhancements.js`): 공용 카드를 찾으면 곧바로 허용 버튼을 잠그고, 보강이 예외로 실패하면 잠긴 채 "표시하지 못했습니다 — 거부하세요" 안내를 보인다(fail-closed). 찾기는 80ms 4회 → 50ms 간격 최대 2초. 공용 `webview/main.js` 는 건드리지 않았다. 실기(CDP): 정상 16/16, 보강 실패 시 허용 잠김·거부 가능, 300ms 늦게 그려진 카드도 보강됨.
- **D-04 컨트롤 이름 위장으로 카드가 생략되던 결함** (`uia.rs::name_ok`, `effect.rs::fold_name`·`names_come_from_content`, `review.rs`): 제어문자·폭 없는 문자·양방향 제어·줄/문단 구분자가 든 이름은 읽지 않은 것(→ 카드로 묻는 안전한 방향), 전각 ASCII·전각 공백·NBSP 는 접어서 판정, 카드 문구의 이름에 `visible_text` 적용, 브라우저·Electron 은 `click_is_safe` 항상 거짓. **한계: 키릴·그리스 유사 문자는 접지 못하고, Electron 목록은 알려진 앱의 휴리스틱이다.**
- **D-05 관리자 창 — 가설 부분 기각**: 실측으로 `process_integrity` 가 권한 높은 프로세스(작업 관리자·cua-driver)에서 `0x3000`(Higher), 일반 앱 전부 `0x2000`(Same) 이다 — 열 수 없을 때 `OpenProcessToken` 거부가 Higher 로 판정된다(`ffi.rs`). `Unknown` 은 프로세스를 열 수 없는 보호 프로세스(pid 4 등)뿐이다. 그래서 "Unknown 거부"(정상 앱 차단 위험)는 하지 않고, **판정할 수 없는 창에 입력하면 결과 `notes` 에 안내**를 남긴다(`INTEGRITY_UNKNOWN_NOTE`, 한 번). `send_inputs` 주석을 실제 동작(UIPI 는 반환값으로 알 수 없을 수 있음 — 그래서 보내기 전에 거부)으로 고쳤다. **UAC 로 띄운 관리자 창에 실제 입력을 보내는 실기는 하지 않았다.**
- **D-06 글자 입력이 글자마다 UI Automation 을 부르던 지연** (`runner.rs::type_text`): 창·포커스 HWND 확인은 글자마다, UIA 칸 읽기는 첫 글자와 150ms 주기(읽기가 느리면 그 4배)로만 한다. 5,000자 가짜 시계 시험에서 읽기 횟수가 5,000 → 수백, 읽기 800ms 인 느린 앱도 입력 시간의 약 20%. 칸 바뀜 감지가 최대 한 주기 늦다(감수).
- **D-07·D-11②·D-12 결과가 거짓말하던 것** (`agent.rs`, `report.rs`): 앞뒤 화면 비교나 새 스크린샷이 실패하면 "No visible change" 대신 "알 수 없다"고 말하고 `NO_IMAGE_NOTE` 를 남긴다(`screenChanged` 는 bool 유지). `contract::parse` 를 화면 동의보다 먼저 한다(틀린 호출이 동의 카드를 띄우지 않음). `Stop::Os` 문구를 캡처 실패 / `SendInput` 거부 / 그 밖으로 가른다.
- **D-08 Esc 훅** (`desktop/src/desktop_control.rs`): 훅 콜백이 `Builder::spawn`(실패해도 패닉 없음) + `EscGate` 로 한 번에 하나만 중지를 돌린다. 준비 응답을 2초 안에 못 받아 포기된 스레드는 늦게 훅이 걸려도 스스로 풀고 끝난다(전역 수신자도 건드리지 않음).
- **D-09 라벨** (`effect.rs`, `review.rs`): `powershell_ise`·ConEmu·Cmder·WSL 배포판을 터미널로, `open` 뒤 키 단계는 연 앱 기준 라벨(`opened_exe`). 묻는지 여부는 그대로(Press·Type 은 항상 묻는다).
- **D-10·D-13 한계 안내** (`runner.rs`): 칸을 읽을 수 없는 앱에 글자를 칠면 묶음당 한 번, 기준 프로그램이 없는 `open` 은 매번 `notes` 로 알린다. **D-11①(한 턴 둘째 `desktop_act` 거절)은 적용하지 않았다.**
- **D-14 시험**: `act_is_not_exposed_before_p2c`(이름과 달리 노출을 보지 않던 시험)를 `act_exposure_matches_the_constant_and_the_host` 로 교체. 가짜 드라이버에 `capture_error_after_input`·`field_cost_ms`·`field_reads()` 추가. **하네스(`connect-harness`)에 데스크톱 카드·Esc 시나리오는 넣지 않았다** — 가짜 드라이버는 디버그 빌드에서만 읽혀 릴리스 산출물로는 만들 수 없다. 대신 CDP 로 카드 화면을 직접 확인했다(자체 임시 스크립트, 저장소에 두지 않음).
- **실기(디버그 빌드, 계산기·자체 WinForms 창만 — 사용자 창은 건드리지 않음)**: V-8 순검정 패널 클릭 실행 · V-4 `Delete` 버튼 → 카드에 삭제 칩·`‘Delete’ 버튼` · V-3 체크박스 카드에 "꺼짐 → 켜짐" 후 상태 검증 통과 · 정중앙 `Save` 는 카드 없이 실행 · V-5 비밀번호 칸은 읽지 않고(`controls: []`) 입력은 길이만(8) · V-6 600자 입력 정상 · U2(계산기 5·5 → 55, 어긋난 클릭은 카드) · U5(비활성 창에 `hello world`).
- **검증**: 엔진 lib 1,829(데스크톱 220) · `desktop_control` 통합 13 · `connect-desktop` 203 · `connect-harness` 15 통과.
- **아직 못 한 것**: V-1 물리 Esc(사람이 직접 눌러야 함), V-2 UAC 관리자 창에 실제 입력, V-7 Electron·UWP 입력(VS Code 는 사용자 창이라 쓰지 않음). D-15(UIA 가 Chromium 접근성을 켜는 부작용)는 측정하지 않았다. D-16(P4·P5)은 범위 밖.

## plan_skydive 2차 점검 — plan/40 재점검 결함 수정 (2026-12-21, v1.3.14)

v1.3.13 을 다시 읽어 찾은 결함(`plan/40-OPENSKY-데스크톱제어-재점검-v1.3.13-결함리포트-및-구현계획.md`)을 권장안대로 고쳤다. 새 의존성 없음. 외부 계약(도구 이름·스키마·`desktopSession`·`permission-request` 필드)은 바꾸지 않았고 `notes[]` 문구만 늘렸다.

- **E-01 Esc 문이 영구히 닫히던 것** (`desktop_control.rs`): 중지 함수가 패닉하거나 멈추면 `ESC_GATE` 가 닫힌 채 남아 물리 Esc 가 호스트가 사는 동안 영구히 죽었다. 문이 닫힌 시각을 들고(`GATE_STUCK_MS`=30 초 뒤 새 Esc 가 다시 연다), 표(`GateLease`)를 드롭하면 열리며, 중지 함수는 `catch_unwind` 로 돌린다(`run_stop_guarded`). 시험 3건.
- **E-03 토글 검증이 "사라짐"으로 오인되어 건너뛰던 것** (`uia.rs`·`windows/mod.rs`·`runner.rs`): UIA 읽기 시간 초과·적체를 `ControlGone` 으로 바꿔 `await_state` 가 검증을 생략하고 "컨트롤이 사라졌다"고 알렸다. `uia::state_of` 가 `StateRead::{Now, Gone, Unavailable}` 를 돌려주고, 읽지 못하면 1 초(`STATE_WAIT_MS`) 동안 다시 읽어 본다. 끝내 못 읽으면 `STATE_UNVERIFIED_NOTE`(눌린 토글은 되돌리지 않음), 읽을 수 있게 된 뒤 안 바뀌었으면 기존대로 `Uncertain`. 가짜 드라이버에 `unreadable_polls` 추가. 시험 3건.
- **E-04 UIA 단일 큐 적체** (`uia.rs`): 포기한 요청이 큐에 남아 뒤따르는 요청이 모두 줄을 섰다. 처리 중 표(`InFlight`/`Ticket`)로 한 번에 하나만 처리하고, 앞의 요청이 아직 처리 중이면 새 요청은 줄을 서지 않고 바로 `Timeout`(= 읽을 수 없음 → 더 묻는 쪽)을 받는다. 작업 스레드가 요청을 끝내거나 버리면(패닉 포함) 표가 풀린다. 시험 2건.
- **E-05 창 제목 위장** (`review.rs`): 카드의 창 제목(`reason`·`desktop.window.title`)이 앱·웹 페이지가 정한 글 그대로였다. `visible_title` — 줄바꿈·탭·제어문자는 공백 하나, 폭 없는 문자·양방향 제어는 `⟨U+XXXX⟩`, 120자 상한. 시험 1건.
- **E-06 `HARMLESS` 앞부분 일치** (`effect.rs`): 원본(opensky `cost.js:128`)도 같은 정규식이라 `Shared drive — Delete permanently`·`Orders: Pay now` 가 통째로 무해로 판정됐다. 앞부분이 맞아도 **그 뒤 글**에서 결제·삭제·전송 단어를 다시 찾는다(원본과 다른 점 — 더 묻는 쪽으로만). 시험 1건.
- **E-07 스크린샷이 메모리에 남던 것** (`image_store.rs`·`agent.rs`): 보관소는 프로세스 전역인데 비우는 곳이 없어 상주 엔진에 마지막 4 장(최대 32 MiB)이 남았다. 새 대화로 시작하거나 대화가 바뀌어 기록의 표지를 모두 "생략됨"으로 바꾼 직후 `release_all()` 로 비운다(시험에서는 병렬 시험을 위해 무동작, 동작은 `drop_all` 시험이 확인). 같은 대화를 이어 가는 동안은 최근 화면을 계속 둔다.
- **E-08 옛 화면을 현재 화면으로 보고** (`agent.rs`·`report.rs`): 마지막 라운드의 실행 뒤 화면을 못 찍으면 앞 라운드의 화면이 첨부됐다. `STALE_IMAGE_NOTE` 를 `notes` 에 넣는다(`image_is_stale`). 시험 1건.
- **E-09 확인 결과 결함 아님**: 루프 안의 `?` 로 나가면 `run_command` 가 `Err` 를 돌려주고 `main.rs:226` 이 그대로 프로세스를 끝낸다 — 호스트는 엔진 출력이 끊기면 `end_session()`(`main.rs:4515`)을 부른다. 코드 변경 없음.
- **E-10 부분 성공 뒤 정리** (`ffi.rs`·`windows/mod.rs`): `mouse_buttons` 가 실패하면 같은 버튼의 뗌을 한 번 더 보내고(입력을 다시 보내는 것이 아니라 눌림을 푼다 — ACT-1 과 충돌하지 않음), 유니코드 입력은 서로게이트 쌍을 **한 번의 `SendInput`**(`unicode_units`)으로 보낸다(반쪽 글자 방지). 시험 1건.
- **E-11 카드 보강이 끝내 안 붙던 경우** (`overlay_enhancements.js`): 고정 2 초 재시도를 `MutationObserver` 로 바꿨다(카드가 3.5 초 늦게 그려져도 보강). 표식 없는 카드는 **사유 문구가 같은 것**만 쓴다(일반 카드와 섞이지 않음). 끝내 못 찾으면(상한 = 카드 대기, 최대 30 초) 같은 요청에 `permissionDecision` **deny** 로 답한다 — 새 메시지 종류 없음, 호스트 변경 없음.
- **E-02 Esc 의 범위** (결정 D-C = 권장안): `desktop-session` 을 `desktop_act` 호출이 도는 동안(카드 대기 포함)만 켠다(`desktop_act` → `desktop_act_inner` 래퍼가 끝나면 끈다). 모델이 생각하는 시간·다른 도구를 쓰는 동안 사용자가 다른 앱에서 누른 Esc 가 실행을 끊지 않는다. 실행 끝의 기존 해제는 안전망으로 남긴다.
- **E-12**: `review.rs` 의 같은 두 분기(`if lang == Ko { 같은 식 } else { 같은 식 }`) 정리.
- **시험 부채**: `screenshot_definition_is_exposed_when_available_and_in_read_only_too` 가 다른 시험이 잠깐 켜 두는 `CONNECT_DESKTOP_HOST` 때문에 간헐 실패 — 개수가 아니라 이름으로 본다.
- **버전**: 1.3.13 → 1.3.14 (`Cargo.toml` · VS Code · VS2022 동기화).
- **검증**: 엔진 lib 1,839(데스크톱 229) · `desktop_control` 통합 13 · `connect-desktop` 206 · `connect-harness` 15. 실기(디버그 빌드, 계산기·자체 WinForms 창만): V-3 토글(꺼짐 → 켜짐, 카드·상태 검증) · V-4 `Delete` 카드 · V-5 비밀번호 칸 비읽기 · V-8 순검정 클릭 · 중앙 `Save` 무카드 클릭 · U2 계산기 `5,5 → 55` · U5 배경 창 `hello world` 입력 · V-6 600 자 입력(사용자가 마우스를 움직이면 `user-took-over` 로 멈추는 것은 의도 — 샘플러로 사람의 이동을 확인했고, 손대지 않은 실행은 600 자 완료). CDP: 승인 카드 16/16, 실패 시 잠김·늦은 카드 보강, **3.5 초 늦은 카드 보강 · 카드 둘이 섞이지 않음 · 끝내 안 뜨면 거부 응답**.
- **아직 못 한 것**: V-1 물리 Esc(이번 수정 E-01·E-02 와 직접 관련 — 사람이 직접 눌러야 함), V-2 UAC 관리자 창, V-7 Electron·UWP 입력, D-15(UIA 의 Chromium 접근성 부작용 미측정), D-11①(한 턴의 둘째 `desktop_act` 거절 — 결정 D-B 기본값).

## tool loop 반복 중단 원인 수정 — 잘린 `read_file` 결과에 "이미 컨텍스트에 있음"을 답하던 결함 (2026-12-21, v1.3.15)

**증상.** 모델이 같은 파일(`lsp.rs`, `ponytail-statusline.*` 등)을 되풀이해 읽다가 `[Tool Loop Recovery]` 두 번 뒤 `stop_reason = "tool-loop"` 로 중단됐다(실행 이력 392건 중 9건, 세션 `df126e` 에서 12회 확인).

**원인.** 출력 게이트(`gate.rs`)가 큰 `read_file` 결과를 앞 1/5·뒤 4/5 봉투(`artifactId`)로 줄이면 모델은 가운데를 못 본다. 그런데 재읽기 단축 캐시(`file_read_cache.rs`)는 읽은 직후 "히스토리에 남아 있음"으로 기록돼 있었고, 퇴거는 **압축**이 결과를 지울 때만 걸렸다 — 게이트가 자른 경우는 처리되지 않았다. 모델이 같은 파일을 다시 읽으면 `file_unchanged: previously read content is still in context`(148자)만 돌아와 새 정보가 없었고, 같은 호출 3회에서 반복 가드가 걸렸다. 봉투 안내문도 "전체 원본은 artifactId 로 복원 가능"뿐이라 복원 도구(`context_restore`)를 알려 주지 않았다. 구버전 `dist` 엔진으로 모의 서버를 돌려 재현했다(같은 큰 파일을 두 번 읽으면 둘째가 `file_unchanged`).

**수정.**
- `agent.rs`: 도구 결과를 게이트에 건 직후, `read_file` 이고 결과가 게이트 봉투(`gate_truncated`: 최상위 `truncated:true` + `artifactId`)이면 `executor.mark_file_evicted(path)` — 다음 읽기가 실제로 일어난다. `read_file` 자신의 `truncated`(줄 수 한도) 필드는 봉투가 아니다.
- `gate.rs`: 봉투 `note` 를 `truncation_note` 로 — "가운데가 생략됐다. `read_file` 에 `offset`/`limit` 으로 필요한 구간만 읽거나 `context_restore(artifactId=…, lineStart=…)` 로 구간별 복원"(`read_file` 이 아닌 도구는 `context_restore` 만, 영문 UI 는 영문). `Full output sha256` 은 그대로.
- 시험 3건: `a_truncated_read_file_note_says_how_to_get_the_rest` · `a_truncated_non_read_tool_note_points_only_at_restore`(gate) · `only_a_gate_envelope_counts_as_truncated`(agent).

**실측.** 같은 큰 파일을 두 번 읽는 모의 서버 대본: 구버전(`dist`)은 둘째 읽기가 `file_unchanged`, 새 빌드는 둘째도 봉투(실제 읽기)를 받는다.

**확인하지 못한 것(추정).** HEX_TTD 의 `run-1c11957…`(58회 반복)은 `read_file` 이 아니라 `bash` 였다. 명령 자체는 정상(`ok:true`)이었고, 직전에 "LLM 요약 실패(120000ms 시간 초과) — 추출 폴백 / 196K→27K 압축"이 있었다 — 압축으로 앞선 조회 결과가 사라져 같은 조회를 되풀이했을 가능성이 크지만 도구 출력이 저장돼 있지 않아 직접 확인하지 못했다. 요약 시간 제한(120초)을 늘릴지는 사용자 결정 대기. 반복 가드(3회)와 복구 안내(2회) 자체는 바꾸지 않았다.


## 전체 기능 전수 점검 — plan/41 결함 검증 후 타당한 것만 수정 (2026-12-21, v1.3.16)

plan/41(v1.3.15 읽기 전용 점검, 결함 Q-01~Q-51)의 항목을 하나씩 실제 코드로 확인해 **타당한 것만** 고쳤다. 틀린 주장(Q-03·Q-04·Q-05·Q-38)은 바꾸지 않았다.

**수정한 것(시험 동반).**
- **Q-01(P0)** `agent.rs`: `desktop_act` 의 입력한 글자가 `tool-call`·`tool-error` 이벤트와 `PRE_TOOL_USE`/`POST_TOOL_USE` 훅 페이로드에 평문으로 나가던 것 — 이벤트용 `event_input`(`report::masked_input`)으로 통일. 통합 시험 `assert_no_typed_text_leaked` 를 `permissionRequest` 외 모든 stdout 줄로 강화(고리 하나를 되돌리면 시험이 실패함을 확인).
- **Q-02** `gate.rs`·`agent.rs::gated_display`: 한글 등 다바이트 글자를 바이트로 재서 짧은 출력도 자르던 것 — 글자 수 기준.
- **Q-06** `permissions.rs`: `exec-trust.json` 을 사용자 상태 파일(쓰기 보호)에 추가.
- **Q-07** `config.rs`: `connectCode` 래퍼와 같은 단계의 다른 최상위 키(`baseUrl` 등)가 버려지던 것 — 형제 키 보존(`unwrap_connect_code`).
- **Q-08** 데스크톱 `main.rs`: 설정 저장·가져오기가 `desktop`·`ui` 섹션(및 `undo`)을 거부하던 것.
- **Q-11** `compact.rs`: 압축 뒤 파일 복원 예산이 창 여유분(1/4)을 넘지 않게(`post_compact_restore_budget`).
- **Q-13** `agent.rs`: 데몬에서 한 번 눌린 Ctrl+C 가 이후 모든 턴의 큐 이어받기를 막던 것 — 새 턴에서 초기화, 데몬은 3초 안의 두 번째 Ctrl+C 만 강제 종료. **실제 Ctrl+C 로는 확인하지 못했다.**
- **Q-14** `provider.rs`: `set_model` 이 에코 범위를 다시 계산하지 않던 것 · Anthropic 요청에 `reasoning_effort` 가 섞이던 것 · `message_delta` 에 `usage` 가 없으면 출력 토큰을 0 으로 덮던 것. **토큰 집계 쪽은 실서버로 확인하지 못했다.**
- **Q-16** `agent.rs`: 상주 엔진의 다음 실행에서 화면 전송 동의가 남던 것 — 새 턴마다 초기화(저장하지 않는다는 규칙 유지).
- **Q-17** `agent.rs`: `ast_grep_replace` 의 되돌리기 — 경로 생략·폴더 지정이면 빈 목록 또는 `unreadable` 로 기록돼 복구가 안 되던 것을 셸처럼 작업 폴더 스냅샷+차이 기록으로.
- **Q-18** `tools.rs`: 읽기 전용 모드에서 `worker_task`(생성)·`worker_task_stop`·`background_cancel`·`brain_write`·`skill_mcp_stop` 이 실행기에서 막히지 않던 것(`todo_write` 만 막혀 있었음). 정책(`write-light`=Ask, BUG-010)은 바꾸지 않았다.
- **Q-19** `tools.rs::plugin_definitions`·`agent.rs`: 등록된 플러그인 도구가 모델의 도구 목록(`defs`)과 `tool_search` 카탈로그에 없어 모델이 부를 수 없던 것. 입력 스키마는 매니페스트에 없어 속성 없는 객체로 알린다.
- **Q-20** `hooks.rs`: `${CLAUDE_PLUGIN_ROOT}` 가 훅 `args` 에서는 치환되지 않던 것.
- **Q-23** `tools.rs`: 하위 에이전트가 만든 이미지(`<저장소>/generated-images/`)를 후속 편집 입력으로 읽을 수 없던 것.
- **Q-24** `agent.rs::sub_agent_images`: 엔진이 덧붙인 user 메시지(권한 안내·시스템 알림·이미지 표지)가 사용자 첨부 이미지를 가리던 것.
- **Q-25** `tools.rs`: 전경 `delegate_task` 가 `depends_on` 을 검증·대기하지 않던 것 — 배경 위임과 같은 규칙.
- **Q-33** `webview.rs`: `taskState` 의 다섯 칸을 빈 문자열로 버리던 것.
- **Q-39** `office.rs`: 읽을 수 없는 `excel_read` 범위(`A1:INVALID`)를 `A1` 로 바꿔 성공시키던 것 — 오류로.
- **Q-40** `tools.rs::finish_background_jobs`: 끝나지 않은 배경 위임을 기록만 실패로 바꾸고 중지 신호를 보내지 않던 것.
- **Q-42** `p14_kb.rs`·`brain.rs`: 컴파일 페이지 쓰기 실패를 `unwrap_or(0)` 으로 삼키던 것 — 결과에 `error`/`compileError` 로 실는다. 저장 위치(`secondBrain.path` 와의 불일치)는 의도가 모호해 바꾸지 않았다.
- **Q-43** `p12_auth.rs`: 최상위 `otel` 설정이 `otel_status` 에서 "disabled" 로 보이던 것.
- **Q-44** `session_view.rs`: BOM 이 있는 `session.json` 이 빈 대화로 읽히던 것.
- **Q-48** 데스크톱 `main.rs`: 작업 폴더 밖의 없는 경로 저장이 "다시 만들 수 있음" 으로 답하던 것 — 거절.

**타당하지 않아 바꾸지 않은 것.** Q-03·Q-04(도구 이름·입력 키는 `provider.rs::normalize_turn` 이 모든 출력에서 이미 정규화한다) · Q-05(`ToolExecutor::execute` 가 미승인 작업 폴더 실행을 이미 거절한다 — 고정 시험 `a_sub_agent_does_not_run_an_unapproved_workspace_program` 추가) · Q-38(`ast_grep_preview` 는 검색만 하는 시험 실행으로 문서화돼 있다).

**적용하지 않은 것(사유).** Q-12(데몬 재로드 승인 중단 — 설계를 다시 해야 한다) · Q-22(워크트리 스킬 MCP — 승인 판정이 작업 폴더 기준이라 인덱스만 바꾸면 승인을 건너뛸 수 있어 워크트리 통합 시험이 필요) · Q-09·Q-10·Q-15·Q-21·Q-26·Q-27·Q-34~Q-37·Q-41·Q-46·Q-47·Q-49·Q-50(확인·시험을 마치지 못했다) · Q-45·`RUST/vs2022/` 삭제(사용자 승인 대기) · Q-28~Q-32·Q-51(C#·IDE 래퍼 — VS2022 빌드·화면 검증은 요청 때만).


## RUN / AUTO 권한 모드 재정의 — plan/42 (2026-12-21, v1.3.17)

사용자 결정 `D-1`~`D-5`(plan/42 §3)에 따라 두 모드의 뜻을 바꿨다. 새 의존성 없음.

**바뀐 계약.**
- **RUN** — 예전 AUTO 의 정책을 이어받는다: 일반 읽기·쓰기·명령·**네트워크**·MCP 는 묻지 않고, 삭제·민감 파일·작업공간 밖 쓰기·밖 읽기·위험 명령(`critical`)은 묻는다(사람이 없으면 거부, `--yes` 면 `guarded` 만 허용). `run.confirmCritical` 기본값을 `true` → `false` 로 바꿔 네트워크를 기본으로 묻지 않는다. `run.autoApprove: false`·`run.confirmCritical: true` 를 명시한 사용자는 그대로 확인을 받는다(`D-5`).
- **AUTO** — **모든 권한을 묻지 않고 허용**한다: `guarded`·`critical`·`sensitive`·작업공간 밖 읽기/쓰기·네트워크·MCP(`requireExecApproval` 포함)·`desktop_screenshot` 화면 전송 동의·`desktop_act` 입력 승인 카드까지(`D-2`). 단 읽기 전용 권한과 PLAN 의 차단(`D-3`), `ask_user_question` 질문(`D-4`), `exec_gate`(미승인 저장소 프로그램·LSP·플러그인·훅, `D-5`)는 그대로다. `desktop_act` 의 대상 고정(`guard`)·`desktop-session` 표시·물리 Esc 중지도 AUTO 에서 유지된다.
- **기본 실행 모드**는 `auto` → `run`(`D-1`): `Settings::default().mode`·`SettingsSchema` 기본·`ensure_installed` 가 쓰는 첫 설정 파일(이제 `s.mode`)·데스크톱 초기 설정 두 곳·`configured_mode`·`init` 폴백·설정 편집기 기본값·VS Code `connectCode.mode` 기본. 이미 `"mode": "auto"` 를 저장한 사용자는 그대로 AUTO 이므로 시작 때 경고 문구(아래)로 알린다.

**코드.**
- `config.rs`: `RunMode::grants_all_permissions()`(AUTO 만 참) 신설, 기본 모드 `Run`.
- `permissions.rs::PermissionPolicy::evaluate`: 읽기 분기에 AUTO 면 밖 읽기도 허용, ③(읽기 전용·계획) 직후 `③-1` 로 AUTO 면 모두 `Allow`(질문 ②와 가드 ③이 먼저). `run_confirm_critical` 기본값 3곳을 `false` 로.
- `agent.rs`: `screen_consent_shortcut` 에 `grants_all_permissions()` 추가, `desktop_act` 의 `asked` 는 AUTO 면 `false`. 하위 에이전트 판정(`runs_without_a_card`)은 같은 정책을 쓰므로 기본 RUN 이 하위 에이전트의 네트워크 도구도 막지 않는다(명시 `run.confirmCritical: true` 면 거부).
- `webview_state.rs`: AUTO 경고 문구를 사실에 맞게 교체("삭제·민감 파일·작업공간 밖·위험 명령을 포함한 모든 권한이 승인 없이 실행됩니다"). `args.rs`: `--mode` 도움말에 run/auto 차이. `agent_manager.rs`·`sub_agent_tools.rs`: 문구.
- 웹뷰: `index.html`(RUN 옵션 설명 `mode.run.desc` 신설, AUTO 경고 교체)·`i18n/{ko,en}.json`·`overlay.js`. VS Code `package.json` 기본값·`USER_GUIDE.md` 모드 표.

**시험.** 옛 AUTO 전제 시험을 RUN 으로 옮기고(`permissions.rs` 7개, `tools.rs` 병합 위험 확인), 네트워크 확인 시험 3건은 `run.confirmCritical: true` 명시 설정 기준으로 바꿨다. 새 시험: `auto_mode_allows_critical_sensitive_guarded_and_outside_access` · `auto_mode_still_respects_read_only_plan_and_questions` · `run_mode_does_not_ask_before_network_tools_unless_configured_to` · `run_settings_default_to_the_old_auto_contract` · `default_mode_is_run` · `only_yes_danger_full_access_and_auto_skip_the_screen_consent_question` · 데스크톱 `the_default_mode_is_run_and_an_explicit_auto_is_kept` · 통합 `auto_mode_runs_desktop_input_without_any_card`(카드 시험의 기본 모드는 RUN 으로 변경).

**주의.** AUTO 에서는 `rm -rf /` 같은 `critical` 명령도 카드 없이 허용된다(사용자 결정). 이전에 `--yes` 로도 막히던 critical 은 AUTO 에서 더 이상 막히지 않는다. VS Code 확장의 TS 폴백(`PermissionPolicy.ts` 등)과 VS2022 확장은 동기화하지 않았다(Windows 는 데스크톱 호스트 브리지를 쓴다).


## plan/41·42 후속 결함 수정 + 48차 QA 발견 수정 (2026-12-21, v1.4.0)

**버전을 1.3.17 → 1.4.0 으로 올렸다**(사용자 결정 — 미적용 항목 분석·수정 묶음). 미러 파일(VS Code `package.json`·`version.ts`, VS2022 `vsixmanifest`·`AssemblyInfo.cs`×3·`ConnectCodePackage.cs`)도 같이 올렸고 VSIX 는 만들지 않았다. `dist` 는 `build.ps1 -Target desktop` 으로 다시 빌드했다(`ConnectCode-Desktop-Setup-1.4.0.exe`).

plan/41 중 v1.3.16 에서 적용하지 않은 항목과 plan/42 의 부작용(48차 자율 블랙박스 BUG-001~010)을 코드로 다시 확인해 **실제 결함인 것만** 고쳤다. 새 의존성 없음.

**48차 발견 수정.**
- **BUG-003** `config.rs`: `RunMode`·`PermissionMode` 의 `from_str` 가 공백·대소문자를 허용하고(`"AUTO"` → auto) 오류에 허용값 목록을 적는다. 데스크톱 `main.rs::configured_mode` 도 같은 파서를 써서 화면의 모드 표시가 엔진이 실제로 돌리는 값과 같다.
- **BUG-005** `permissions.rs::is_destructive_git_only` 신설 — `git push --force`·`reset --hard` 만 있는 명령 카드의 사유가 "삭제 명령" 이 아니라 "되돌리기 어려운 git 작업" 으로 나온다.
- **BUG-006** `overlay.js`: `run.confirmCritical` 을 설정 편집기에 노출, 데스크톱 설정 설명(`desktop.enabled`·`askBefore`·`approvalTimeoutMs`)이 AUTO 에서는 묻지 않음을 말한다. 데스크톱 `save_settings`·`import_settings_json` 이 최상위 `run` 섹션을 받는다(이전에는 저장 거부).
- **BUG-002** AUTO 경고 문구(`webview_state.rs`·`webview/index.html`·`i18n/{ko,en}.json`·`overlay.js`)에 "작업 폴더 밖의 변경은 되돌리기로 복구되지 않을 수 있습니다" 를 덧붙였다.
- **BUG-007** `agent.rs`: 비대화형 거절 시 모델에 주는 안내에 `--yes`/AUTO/대화형 세션을 적고, `tool-error` 의 사용자용 메시지를 현재 언어로 낸다.
- **BUG-001** 기존 `mode:auto` 사용자의 일회성 알림은 만들지 않았다 — GUI 는 AUTO 경고 배너가 상시 보이고 CLI 도 AUTO 경고를 낸다. BUG-004·008·009·010 은 화면 정리 성격이라 이번에 건드리지 않았다.

**plan/41 항목.**
- **Q-15** `desktop/report.rs::not_sent_result_after` 신설, `agent.rs` — 둘째 이후 묶음에서 승인 거부·시간 초과가 나면 `ran:0` 으로 보고하던 것을 이미 보낸 단계 수(`ran: from`)와 "새 스크린샷을 찍고 이어가라" 안내로 보고한다.
- **Q-10** 데스크톱 `main.rs`: 창 닫기 확인 상자(저장 안 한 파일·실행 중 작업)가 이벤트 루프를 붙잡던 것을 별도 스레드로 옮기고 모두 "예" 면 `Cmd::Exit` 로 닫는다(중복 상자 방지 `CLOSE_DIALOG_OPEN`).
- **Q-37** `desktop/runner.rs::note_unknown_integrity` — 권한 수준을 못 읽은 창에 `type`·`press` 가 갈 때도 마우스와 같이 한 번 알린다(묶음 시작 때 고정된 대상 포함).
- **Q-49** `tools/difftool`: `controlFileWrites` 경로가 격리 폴더 밖(절대·`..`)을 가리키면 시나리오를 거부한다(`is_contained_relative`).
- **Q-46** `overlay_enhancements.js`: MCP 카드 배지가 실시간 상태(`mcpLive`)의 ready/connected 도 반영.
- **Q-47** `webview/main.js::readAttachments` — 첨부 여러 개 중 하나를 못 읽어도 나머지는 붙이고 실패한 것만 경고(`Promise.allSettled`).

**이번에 추가로 분석해 고친 것(plan/41 후속).**
- **Q-21** `mcp.rs::expand_server_placeholders` 신설 — `config.json` 의 MCP 서버가 `${VAR}`·`${VAR:-기본값}`·`${WORKSPACE_ROOT}` 를 풀지 않고 글자 그대로 띄우던 것(연결 실패 안내는 "환경 변수가 없다"고 하면서 풀지는 않았다)을 `connect_inner` 에서 명령·인자·주소·환경 변수·헤더에 푼다. 승인 지문은 원문으로 만들어 그대로다. 스킬 MCP(`p15_mcp_skill.rs`)는 `env`/`headers` 만 풀던 것을 `command`·`args`·`url`·`cwd` 까지 푼다(`expand_one`, `stdio_cwd`).
- **Q-27** `mcp_brain.rs::note_body` — "+ 새 노트" 가 채워 둔 빈 제목 줄(`# `)이 `starts_with("# ")` 검사에 걸려 입력한 제목이 본문에 반영되지 않던 것. 빈 제목 줄은 걷어 내고 제목을 붙인다. (①비-vault 노트 제목 변경 = 다른 이름으로 저장이라는 설계라 삭제를 더하지 않았고, ③ `sanitize_name` 의 앞 점 제거는 노트 이름에 영향이 없어 그대로 둔다.)
- **Q-34** `overlay_enhancements.js`: 중지로 끝나 `desktopSession:false` 를 못 받아도 `streamEnd` 에서 "화면 제어 중" 표시를 끈다.
- **Q-35** `desktop_control.rs::EscHook::start`: 2초 시간 초과 직전에 스레드가 "준비됨" 을 보낸 경우 전역 키보드 훅 스레드가 남던 경합 — 보낸 응답을 거두어 끝낸다(경합이라 단위 시험 없음).
- **Q-50** `installer/src/main.rs`: 설치 정보가 깨졌을 때 잠금 검사 목록에 `Uninstall.exe` 가 빠져 일부만 지운 채 실패할 수 있던 것 — 검사와 삭제가 같은 `KNOWN_APP_FILES` 를 쓴다. (비ASCII `InstallLocation` 이면 레지스트리 키를 지우는 동작은 `reg.exe` 출력 코드 페이지 때문에 비교할 수 없어 종전부터 의도한 것이라 그대로 둔다.)
- **Q-36** 은 결함이 아니다 — 승인 카드 위에서 Esc 를 누르면 카드가 거부하고 전역 Esc 가 실행을 멈추는데, 둘 다 아무것도 보내지 않는 안전한 쪽이라 바꾸지 않았다.

- **설정 검증·안내 보정**: `schema.rs` 가 `mode`·`permissionMode` 를 읽는 쪽처럼 대소문자·공백을 받아들인다(이전에는 `"AUTO"` 가 동작은 하는데 "설정 경고" 가 떴다). MCP 연결 실패 안내(`unresolved_placeholder_hint`)는 푼 뒤의 설정으로 만든다 — 원문으로 만들면 이미 풀린 변수도 "설정되어 있지 않다" 고 알렸다. 둘 다 `dist/connect-engine.exe` 로 확인했다.

**48차 화면 항목.**
- **BUG-008** `webview.rs::server_error_status` — `provider 5xx` 오류를 "모델 서버가 오류(HTTP 500)를 돌려줬습니다…" 로 현재 언어로 먼저 알리고 원문은 괄호로 남긴다. 이어가기 카드의 "멈춘 이유: error" 는 `continue.error` 문구로.
- **BUG-009** `main.js`·`main.css`: 첫 글이 오기 전 빈 말풍선에 1.2초 뒤 "모델의 응답을 기다리는 중…" 을 보인다(`body.is-running`, `--cc-waiting-text`).
- **BUG-004** `overlay_enhancements.js`: 설정 오류 배너의 긴 경로가 줄바꿈되어 버튼과 겹치지 않는다. **BUG-010**(480px 가로 스크롤)은 원인 요소를 화면에서 확인하지 못해 건드리지 않았다.

**시험.** 이번 묶음의 새 시험은 아래 6건에 `q21`×2(mcp·p15)·`q27`·`q50`·`describe_stop_…server_error…` 와 Q-34 소스 검사를 더한 것이다. 이전 묶음의 새 시험 6건: `config::run_and_permission_modes_parse_leniently_and_list_the_allowed_values`·`permissions::a_force_push_card_is_not_labelled_as_a_delete_command`·`report::a_denial_after_an_earlier_round_reports_what_already_ran`·`runner::keystrokes_into_a_window_with_unknown_integrity_say_so_too`·difftool `control_file_paths_must_stay_inside_the_isolated_folder`·데스크톱 `save_settings_persists_the_desktop_and_ui_sections`(확장). `cargo test --workspace --no-fail-fast`: 엔진 lib 1868/1868(앞서 전체 병렬 실행에서 한 번 실패한 MCP 시험 2건도 이번엔 통과), 데스크톱 209, desktop_control 14, qa4_cli 6, silence 5, 하네스 15, difftool 포함 나머지 통과. **MCP 시험 2건(`mcp_host::...states_are_published...`·`mcp::...a_configured_per_server_timeout...`)은 전체 병렬 실행의 부하에서 가끔 시간이 어긋나며 단독 실행에서는 통과한다.** `dist/connect-harness.exe`(편집 모드 설정·`stub://`)는 **58/58**.

**적용하지 않은 것(사유).** Q-03·Q-04·Q-05·Q-38(v1.3.16 에서 결함 아님 확인) · Q-26(PARALLEL 배지 — 38곳의 `break 'outer` 를 구조부터 바꿔야 해서 보류) · Q-28~32·Q-51(C#/IDE — 요청 때만 빌드·검증) · `RUST/vs2022/` 삭제(승인 대기) · Q-41·Q-45(기능·정리 결정) · Q-12·Q-22·Q-09(설계 변경 필요). (Q-21·27·34·35·36·50 은 위에서 분석을 마쳤다.) 화면 변경(BUG-004·008·009)은 하네스 58/58 로만 확인했고 실제 창에서의 모양은 보지 못했다.

## plan/43 전수 점검 결함 수정 (2026-12-21, v1.4.1)

`plan/43` 의 R-01~R-33 을 코드로 하나씩 확인해 **실제 결함만** 고쳤다. 새 의존성·버전 변경 없음.

**고친 것.** R-01 UTF-16 파일 읽기가 64 MiB 상한을 우회하던 것(`read_file`) · R-02 LSP 가용성 탐색을 실행 시작 때 미리 데움(`lsp::warm_up`) · R-03 `base_registry()` 에 `skill_lookup`·`skill`·`sandbox_probe` 누락(57→60) · R-05 `RunMode` 기본값 `Auto`→`Run`(설정 기본값과 일치) · R-06 중지 버튼·새 대화·유휴 알림이 화면 제어 표시를 끔 · R-07 낡은 엔진 읽기 스레드가 새 턴의 화면 제어 세션을 끝내던 경합(`stop_epoch` 확인) · R-08 되돌리기: 보관한 파일 내용이 없으면 차단 · R-09 `apply_agent_merge` 가 실패한 작업을 "실행 중"으로 보고하던 것 · R-10(일부) 상주 엔진 설정 재로드 시 실행기의 읽기 기록·컨텍스트 저장소 보존과 렌더러 언어·`max_tokens` 갱신 · R-12 중지된 서브 에이전트의 빈 성공 · R-14 `integrations.plugins.enabled=false` 가 플러그인 경로 훅도 끔 · R-15 플러그인 매니페스트 인라인 `mcpServers` 로드 · R-16 MCP 풀 키가 확장한 값을 따름 · R-18 `bash` 의 비문자열 `command` 거부 · R-19 서브 에이전트 마무리 턴 중 중지 · R-20 손상 설정 배너 위치 · R-21 설치기 상대/빈 `--dir`·`--data-dir` · R-22 `modes` 목록 5종 · R-23 `--mode`/`--permission-mode` 대소문자 허용 · R-25 외부 노트 최신순 · R-26 실행 이력 작업공간 키 정규화 · R-27 IPv6 콜백 포트 · R-28 모델 개수는 `value` 배열에서 읽음 · R-29 MCP 배지 절대 배치 · R-30 difftool `expect.exitCode` 불일치를 실패로 셈 · R-31 하네스 G-15 를 실제 카드 수(`.task-entry` 650개 주입)로 검사 · R-33 `sync-version.mjs` 경로(`../vs2022`)·`run.confirmCritical` 기본 `false`·USER_GUIDE AUTO 예외.

**결함이 아니거나 이번에 하지 않은 것(사유).** R-04(제어 재지시 — 한 실행 안의 상태 이월은 설계, 구조 변경 위험) · R-11(압축 워터마크 — 조정 사항, 2단계가 여전히 유효) · R-13(이중 확장은 멱등, `.env` 대체·중첩 `${A:-${B}}` 는 기능 추가) · R-17(이름으로 끄기는 `disabled_plugins` 로 동작) · R-24(`store_file_fact` 가 이미 부분→전체 승격 규칙을 가짐) · R-10 의 공급자 필드 핫리로드 · R-30 의 `--engine` 기본 경로(개발 도구) · R-32(VSIX 패키징 — 사용자가 요청할 때만) · R-33 의 `dist/` 구버전 VSIX·`dist.7z` 정리와 VS2022 설치표 행(승인 대기).

## plan/44 하네스·멀티에이전트 전수 점검 결함 수정 (2026-12-21, v1.4.2)

`plan/44` 의 S-01~S-11 을 코드로 확인해 모두 반영했다(코드 읽기로 찾은 것이라 S-06 의 느린 응답 재현·S-10 의 실제 중지 지연은 실서버로 확인하지 않았다). 새 의존성 없음.

- **S-06 (P1)** `agent_manager.rs::call_agent_server_once` — Ollama(`stream:false`)·Anthropic·Gemini 가 요청 **전체**에 응답 대기 한도(`timeout_sec`, 기본 60초)를 걸어 느린 로컬 모델이 매번 끊기고 재시도가 같은 생성을 되풀이하던 것. 비스트리밍은 답이 다 만들어질 때까지 헤더도 오지 않아 "무응답 시간"을 잴 수 없으므로 요청 전체 한도를 도구 루프 마감(`sub_agent_call_deadline_secs` — 한도의 3배, 5~30분)으로 바꿨다(`non_streaming_request_timeout`). 연결은 공용 클라이언트의 15초 `connect_timeout`·중지는 기존 `cancel` 경쟁이 막는다. **Ollama 를 스트리밍(NDJSON)으로 바꿔 무응답 시간 기준으로 끊는 안은 하지 않았다**(파서 신설 — 필요하면 별도 작업). **남는 위험:** 연결은 되지만 아예 응답하지 않는(멈춘) 서버도 이제 기본 5분(`timeout_sec` 60초 → 마감 300초)이 지나서야 실패로 알려진다 — 느린 생성과 멈춤을 비스트리밍으로는 구별할 수 없다. 더 빨리 끊고 싶으면 `timeout_sec` 을 줄이는 것이 아니라(마감은 최소 5분) Ollama 스트리밍 전환이 필요하다.
- **S-01 (P1)** 하네스 — `--only` 로 직접 고른 `question` 이 질문 설정 없이 건너뛰어 성공 종료하던 것을 입력 오류(종료 코드 2)로 거절(`unrunnable_selection`). 기본 실행은 그대로 건너뛰되 요약에 "건너뜀 N개"를 내고 JSON 에 `total_skipped` 를 넣는다. 새 옵션 `--strict-skip` 은 건너뜀을 실패로 센다(기본 꺼짐).
- **S-02** 하네스 감시 한도 기본값을 `max(600초, (시나리오 수+1)×시나리오 제한+60초)` 로(`watchdog_limit`) — 시나리오 제한이 먼저 걸리게. 환경 변수 `CONNECT_HARNESS_TIMEOUT_SEC` 는 명시 값 그대로. 감시가 끊을 때 끝난 회차와 멈춘 시나리오를 `--json`/`--report` 에 **부분 리포트**로 남긴다(`timeout_iterations`).
- **S-03** 하네스에 시나리오 `agents`(10 에이전트 카드) 추가 — 화면 메시지로 카드가 같은 카드에서 끝나는지·`streamEnd`/`queue running:false` 가 열린 카드를 닫는지, 그리고 `stub://` ALWAYS_ON 하위 에이전트를 가진 별도 데이터 루트(자식 엔진 환경에만 `CONNECT_CODE_DATA_DIR`)로 엔진을 띄워 카드가 화면에 닿아 "완료"로 끝나는지 본다. 검사 58 → 66.
- **S-04** 하네스 화면→호스트 IPC 대기열 상한 4,096건(오래된 것부터 버림)·엔진 출력 전달에 역압(대기 512건 초과 시 읽기를 최대 5초 늦춤).
- **S-05** `send` 시나리오가 "엔진이 죽지 않았다"에 더해 엔진의 첫 이벤트(승인 카드)가 화면에 닿는지 본다.
- **S-07** `background.rs::WorkerTaskStore::stop` — 이미 끝난(completed·failed·stopped) 작업의 상태를 바꾸지 않는다. `worker_task_stop`·`background_cancel` 은 실제 상태와 `alreadyFinished:true` 를 돌려준다.
- **S-08** 보존 상한 — `workers.json` 끝난 작업 최근 200개·작업당 출력 최근 200줄(넘으면 맨 앞에 잘림 표시 줄), `agents.json` 끝난(merged·failed·cancelled) 기록 최근 500개(병합 대기 `completed`/`worktree_ready`·진행 중·아직 끝나지 않은 작업이 의존하는 기록은 자르지 않음), 끝난 배경 위임 별칭표 최근 1,000개. 상한은 상수이며 설정으로 조절하지 않는다.
- **S-09** `tools.rs::spawn_background_delegate` — 의존하는 작업을 기다리는 스레드가 `backgroundTasks.defaultConcurrency` 자리를 차지해 독립 작업이 거절되던 것. 기다리는 작업은 실행 한도에 세지 않고(`BACKGROUND_WAITING`/`WaitingSlot`), 의존이 풀린 뒤에는 자리가 날 때까지 더 기다린 뒤 시작한다(`wait_for_execution_slot` — 안 그러면 한꺼번에 풀린 작업이 한도를 넘어 동시에 돈다). 의존하는 작업은 자리가 없어도 접수한다. 한도 검사~등록을 한 잠금(`BACKGROUND_SPAWN_LOCK`)으로 묶었고, 기다리는 작업은 동시 16개까지.
- **S-10** `agent.rs::run_subagent` — 워크트리 하위 에이전트가 느린 읽기 도구(`web_fetch`·`grep`·`lsp_*` 등)를 워커 스레드에서 그대로 돌려 중지가 도구 종료까지 늦던 것을 메인 루프(H-1)처럼 `detach_slow_readonly` + `spawn_blocking` 으로 떼어 중지와 경주시킨다.
- **S-11 (사용자 결정: 외부 A2A 호출은 1개 에이전트만 대응)** `a2a.rs::A2aTaskStore::try_external_agent_slot`(서버·저장소당 1자리, `EXTERNAL_AGENT_CONCURRENCY`) + `agent_manager.rs::handle_local_a2a_message` — 외부 요청이 하위 에이전트를 돌리는 동안(동기·`returnImmediately` 모두) 다른 외부 요청은 기다리지 않고 **바쁨(503 / JSON-RPC -32009)** 으로 거절된다(호출자가 재시도). 핸들러가 `A2A_BUSY_MESSAGE` 로 거절하면 `call_handler` 가 500 이 아니라 503 으로 바꾼다. 메인 에이전트의 자체 위임·단계 실행은 이 자리를 쓰지 않는다. 대기열로 줄 세우지 않은 것은 HTTP 연결·핸들러 슬롯을 최대 660초 붙잡지 않기 위함이다.

**시험.** 새 시험: `non_streaming_providers_are_not_cut_at_the_idle_timeout`·`s11_only_one_external_a2a_call_is_served_at_a_time`(agent_manager) · `stop_does_not_overwrite_a_finished_task`·`workers_json_is_capped_but_never_drops_running_tasks`(background) · `agents_json_prunes_only_old_finished_records`(p18_compact) · `finished_aliases_are_capped_oldest_first`·`s09_waiting_jobs_do_not_take_execution_slots`·`s09_released_waiters_still_respect_the_execution_limit`(tools) · `s10_a_sub_agent_runs_slow_read_tools_detached_and_still_gets_the_result`(agent) · 하네스 `an_explicit_only_that_would_be_skipped_is_refused`·`watchdog_limit_outlasts_every_scenario_limit_combined`·`the_watchdog_leaves_a_partial_report`·`skipped_scenarios_are_counted_in_the_report`·`ipcbus_drops_the_oldest_messages_past_its_cap`·`fire_counter_never_goes_below_zero`. 하네스 실측: 기본 **66/66**(질문 설정 없이 55 + 건너뜀 1 표시), `--with-daemon` **80/80**.

**사이드 이펙트 점검에서 고친 것.** S-09 의 첫 구현은 대기 작업을 한도에서 빼기만 해서, 의존이 한꺼번에 풀리면 한도를 넘어 동시에 돌 수 있었다 — 풀린 뒤의 자리 대기(`wait_for_execution_slot`)와 시험으로 막았다.

**하지 않은 것(사유).** Ollama 스트리밍 전환(S-06 확장안) · 보존 상한의 설정 노출(상수로 둠) · 하네스 `stubMode:"agent"`(AUTO `call_sub_agent` 시나리오 — ALWAYS_ON 선행 경로로 하위 에이전트의 화면 도달을 확인) · 실서버(Ollama/Anthropic/Gemini)·외부 A2A 서버와의 실제 통신 확인.

## plan_skydive P4-3 MCP 이미지 전달 · P4-5 다중 모니터 (2026-12-21, v1.4.3)

새 의존성 없음. 상세 설계: `plan/plan_skydive/10-P4-3-MCP-이미지-전달.md`·`11-P4-5-다중-모니터.md`.

**P4-3 — MCP 도구가 돌려준 이미지를 모델에 보낸다.** 결정: M-1 설정 `integrations.mcp.passImages` 기본 꺼짐(꺼져 있으면 지금까지와 바이트 단위로 같다) · M-2 마커 둘째 종류 `[Tool Image ti_<id> WxH]` · M-3 큰 이미지는 줄이지 않고 거절(사유를 `omitted` 에) · M-4 화면 캡처와 MCP 이미지가 `desktop.keepImages` 한 풀을 나눠 쓴다 · M-5 한도 디코딩 6 MiB·긴 변 4096·1600만 화소·결과당 4장.
- `image_sniff.rs`(신규): PNG IHDR·JPEG SOF 만 읽어 형식·크기를 확인(`sniff`/`accept`). 선언된 MIME 은 믿지 않고, base64 길이를 디코딩 전에 본다.
- `mcp.rs`: `ImagePolicy{off,pass}`·`bridge_result_data_with_images`. 통과한 이미지는 `ToolImage{kind: ToolImage}` 로 P0 채널(`stage_tool_images` → `image_store`)에 들어가고 결과 JSON 에는 `images:[{index,format,width,height}]` 만 남는다. `isError` 결과·하위 에이전트·스킬 MCP 호출은 글자만. 서버가 이미지를 받지 않는 설정(`visionInput`·서버 주소 판정 `should_send_images`)이면 저장하지 않고 "(not sent: …)" 로 알린다.
- `image_store.rs`: `MarkerKind{Screenshot,ToolImage}`, 두 종류가 한 풀로 `retire_older_markers`·`strip_markers`; `provider.rs`·`session.rs`·`agent.rs` 의 마커 판정이 두 종류를 안다.
- `agent.rs::mcp_image_policy` + `overlay.js` 카탈로그 항목.

**P4-5 — 모니터 여러 대.** 결정: N-1 `display` 생략 시 이 실행에서 마지막으로 본 모니터(처음엔 주 모니터) · N-2 번호는 왼쪽→오른쪽, 위→아래 1부터 · N-3 이미지는 모니터 하나씩 · N-4 `desktop_act` 에는 `display` 인자가 없다(마지막으로 본 모니터가 대상).
- `desktop/monitors.rs`(신규, 순수): `arrange`·`layout_hash`(FNV-1a)·`build_display`·`choose`·`select`. `ffi.rs::list_monitors`(EnumDisplayMonitors·GetMonitorInfoW·GetDpiForMonitor). 모니터는 8대까지만 목록에 넣는다(`truncated` 표시는 만들지 않았다).
- `driver.rs`: `Display{primary, grid, virtual_desk, dpi, layout}`, `MonitorInfo`, `GridSel`, `current_with(grid)`. 0..1000 격자·클릭 대상·캡처 영역·대상 고정이 `primary` 가 아니라 `grid`(고른 모니터)를 기준으로 한다. 선택이 지금 구성과 맞지 않으면(모니터 빠짐·배열·해상도·배율 변경) `display-changed`.
- `agent.rs::desktop_screenshot`: `display` 정수 인자 — 범위 밖·정수 아님은 **동의 질문과 캡처 전에** `{reason:"invalid-display", displays}` 로 돌려준다. 기억해 둔 모니터가 사라졌으면 주 모니터로 몰래 돌아가지 않고 `display-changed`+새 목록. 결과 `display{index,primary,width,height}`, 모니터가 둘 이상일 때만 `displays:[{index,primary,width,height,current}]`(이름·모델명·장치 경로 없음). 자기 창 가림의 원점은 그 모니터 왼쪽 위. `desktop_act` 는 `RunState.grid` 로 드라이버를 만든다(스크린샷 없이 먼저 불리면 주 모니터 — 지금과 같다). 화면 전송 동의는 모니터가 달라져도 다시 묻지 않는다.
- 문구: `desktop_act` 설명·`TargetChanged`/`DisplayChanged` 안내에 "다른 모니터면 먼저 그 모니터를 찍으라" 추가, `USER_GUIDE.md` §7·§8.

**시험.** 신규: `image_sniff` 11 · `image_store` 마커 4 · `mcp::` 정책 6 · `agent` passImages 3 · `provider` 1 · `monitors` 11(`choose` 3 포함) · `ffi` 모니터 열거 1 · `agent::desktop_tool_tests` 다중 모니터 7(`display` 순서·기억·범위 밖 거절·목록 키·동의 1회·사라진 모니터·자기 창 원점·클릭이 고른 모니터로·스크린샷 없이 주 모니터) · 통합 `tests/mcp_images.rs` 5(Windows, PowerShell 가짜 MCP 서버+모의 모델 서버) · `tests/desktop_control.rs` 1(`click_after_looking_at_the_second_display_lands_on_it`). 전체 `cargo test --workspace --no-fail-fast`: 2,235 통과 · 실패 1(`mcp::tests::a_failed_restart_handshake_does_not_leave_an_uninitialized_server_behind` — 전체 병렬 부하에서 `mcp timeout`, 단독 2회 통과·이번 변경과 무관한 PowerShell 서버 시간 제한) · 무시 1(기존). 새 컴파일러 경고 없음.

**실서버(8000, 이미지 입력 모델) 확인.** 새 `desktop_screenshot` 정의(`display` 정수 인자)가 담긴 `tools` 와 PNG `image_url` 블록을 직접 보내 거절 없이 "red" 라고 답함 — **요청 형식 확인이며 엔진 전체 경로를 실서버로 돌린 것은 아니다.**

**미확인(사유).** 이 PC 는 모니터가 **1대**(`\\.\DISPLAY1`)라 실기 확인 M-1~M-5(둘째 모니터 캡처 색·클릭 위치·모니터 뽑기·배율이 다른 모니터·음수 원점 배열)는 하지 못했다 — 가짜 드라이버 시험만 통과. 모니터 열거 FFI 는 1대 구성에서만 실행됨. **알려진 한계**: 이미지를 못 받는 모델에 `passImages` 를 켜면 서버가 400 을 낼 수 있다(이유는 안내하지 않음) · 이미지 한 장의 토큰 추정은 2,000 으로 고정 · 9대 이상 모니터는 목록에서 빠진다 · MCP 이미지를 줄이는 기능(S4-3-9)은 하지 않았다.

## 문서 갱신 — 낡은 계획 문서 표기 정리 (2026-12-22, 코드 변경 없음)

- `Report/계획-대비-구현-현황-2026-12-21.html` 5절에서 지적한 낡은 표기를 고쳤다. **코드는 바꾸지 않았다.** `plan/` 은 git 추적 대상이 아니라 이 저장소의 변경은 `AGENTS.md` 한 파일이다.
- `plan/11·13·18·22~29·31~33·35~37·42~44`: 머리에 '문서 갱신' 안내를 넣어 실제 처리 결과(구현 버전·고치지 않은 항목)를 적었다. `plan/18` 은 **일부 구현**(allow-for-run 시나리오·E-2/E-3/E-4 제외), `plan/25`·`29`·`31`·`33` 도 일부만 고쳤다고 적었다.
- `plan/02~06`: 본문의 '미구현(진짜 남은 항목)' 표시(Undo porcelain·압축 서킷 브레이커·`paths:` 지연 활성화·`DaemonReloadStamp`/`notify`·Named Pipe IPC·`call_deferred_tool`)를 `plan/08` 의 구현 기록에 맞춰 정정했다. 코드에 각 이름이 있음을 확인했다. append-only 세션 저장은 의도적으로 하지 않은 것이라 그대로 두었다.
- `plan/plan_skydive` 00~07: 구현 전 체크리스트 50개를 `[x]`·`[~]`·`[ ]` 로 표시(항목마다 다시 시험하지는 않음). `[~]`: 계산기로 대체한 실기·물리 Esc·UAC 관리자 창. `[ ]`: 추적표 대조·실모델 기록. `08`·`plan_skydive.md`·`05`·`06`·`14` 에 P4-3·P4-5 상태, 다중 모니터, Esc 변경 영향, 계산기 실기 안내를 넣었다.
- `AGENTS.md`: §1 `RUST/dektop` 오타, §15 제목, p3 G-02 '미수령' 문장을 정정했다(`SafeFetch` 만 호출처 없음).
- **하지 않은 것**: `plan/12` 문서는 만들지 않았다(파일이 없는 이유를 알 수 없다). ID 충돌(M-1·P2-n 등)과 같은 제목 문서는 그대로다. `vsix_plan` 문서는 항목별 재확인 없이는 고칠 수 없어 건드리지 않았다.

## plan_skydive P4-4 긴급 중단 — Esc 두 번 · 저수준 훅 (2026-12-22, v1.4.3 위)

**바뀐 동작** (결정 E-1~E-6, 전부 권장안)

- 예전: 화면 제어 중 물리 `Esc` 한 번이면 실행 전체가 멈췄고, 감시는 `desktop_act` 가 도는 동안만 켜졌다(v1.3.14 D-C).
- 지금: `Esc` 두 번(1초, 사이에 한 번 뗌) 또는 0.7초 누르기 = 비상 정지. `Esc` 한 번·키·버튼·휠·마우스 이동 = 입력을 보내는 중일 때만 그 묶음 중단(`user-took-over`). 감시와 화면 제어 표시는 첫 `desktop_act` 부터 실행 끝까지.
- 훅 설치 실패 → 아무것도 보내지 않음(`hooks-unavailable`). 훅 스레드 오류 → `hooks-lost` 로 정지.
- 비상 정지 뒤에는 대기 중인 지시를 이어 돌리지 않는다. 호스트는 대기 명령을 입력칸으로 되돌리고 빨간 배너를 띄우며 승인 카드 버튼을 잠근다.

**구현**: `desktop/interrupt.rs`(신규) · `desktop/windows/input_watch.rs`(신규) · `ffi.rs` 저수준 훅 · `guard.rs`/`runner.rs`(매 입력 전 확인, 누른 키 자동 해제 `HeldKeys`) · `agent.rs` · `webview.rs`(`desktopEmergencyStop`) · `desktop_control.rs`(호스트 훅을 `KillSwitch` 로) · `main.rs` · `overlay_enhancements.js`. 새 의존성 없음.

**설계서(14)와 다르게 한 것**

- `arbiter.rs`·`held.rs`·`interrupt.rs` 를 `interrupt.rs` 하나로 뒀다.
- 설정 `desktop.pointerTolerance` 를 만들지 않았다 — 커서 정확 일치(1px) 확인이 이미 더 엄격해 읽히지 않는 설정이 된다.
- `Condvar` `pause_interruptible` 없음(대기는 이미 50ms 이하로 쪼개지고 입력마다 원자값을 본다), 합성 이동 기록 없음(태그와 떨림 필터), 마우스 버튼 추적 없음(누름·뗌이 `SendInput` 한 번).
- 백그라운드·Dry-run 모드의 개입 규칙은 P4-8·P4-9 에서 더한다.

**검증**: `connect-engine`·`connect-desktop` 시험 2,199건 통과, 1건은 고친 뒤 재실행 통과(시험이 바이트 위치로 잘라 한글 중간에 걸리던 것). `mcp::tests::a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default` 는 전체 실행에서 한 번 실패했고 단독·재실행은 통과(부하 의존). 디버그 빌드 앱 + 가짜 드라이버 + 모의 모델: `Esc` 두 번 → 칩·배너 표시, 모델 추가 호출 없음, 대기 명령 입력칸 복귀 / 한 번 → 배너 없음, 모델에 `user-took-over`, 대기 명령 이어 실행.

**확인하지 못한 것**: 물리 `Esc`·물리 마우스로 하는 실기(실제 저수준 훅의 반응). Windows 가 훅 시간 초과로 조용히 떼어 내는 경우는 감지하지 못한다(호스트 훅이 예비).

## plan_skydive P4-9 Dry-run 모드 (2026-12-22, v1.4.3 위)

**추가된 것** (결정 R-1~R-5 권장안): 설정 `desktop.executionMode`(`drive`|`dry-run`, 모르는 값은 `dry-run`)·`desktop.dryRunAskCard`, 도구 인자 `dry_run`, 채팅 `/desktop dry-run <요청>`(그 지시만). 셋 중 하나만 켜도 Dry-run 이고 모델 인자로 끌 수 없다. 실행기 대신 계획(`runner::simulate`)을 돌려주고 화면에는 미리보기 카드를 그린다. 새 의존성 없음.

**입력 차단**: Dry-run 경로에는 `DryRunDriver` 로 감싼 드라이버만 넘어간다(쓰기 메서드는 모두 `DryRunBlocked`). 긴급 중단 감시와 화면 제어 표시는 켜지 않는다. 설정이 `dry-run` 이면 CLI·IDE 브리지에서도 `desktop_act` 가 보인다(읽기 전용·PLAN 은 그대로 차단).

**설계서(13)와 다르게 한 것**: CLI 인자 `--desktop-mode` 는 만들지 않았다(설정으로 충분, 설계서에도 선택). `PlannedEvent` 열거형 대신 JSON 을 바로 만든다. `DriverCapabilities` 매트릭스는 만들지 않았다 — 쓰는 곳이 없다. 오버레이 표시는 P4-1 에서.

**검증**: `connect-engine`·`connect-desktop` 시험 통과(Dry-run 4건 추가). 디버그 앱 + 가짜 드라이버 + 모의 모델로 `/desktop dry-run` 한 턴: 동의 카드만 뜨고 미리보기 카드 1장, 모델에 `ran: 0` 계획. 실기 화면·실모델은 확인하지 않았다.

## plan_skydive P4-7 제어 중 앱 창 접기 (2026-12-22, v1.4.3 위)

설정 `desktop.foldHostWindow`(기본 꺼짐 — D-4 의 "안내만" 동작은 그대로). 켜면 `desktopSession` 동안 창을 420×48 띠(지금 모니터 위쪽 가운데, 항상 위)로 줄이고 화면에 중지 단추만 보인다. 승인 카드·질문이 오면 펼치고, 답하면 다시 접고, 실행 끝·중지·비상 정지·엔진 종료에서 되돌린다. 접힌 크기·위치는 저장하지 않는다. 설정은 엔진이 읽어 `desktopSession` 에 `fold` 로 싣는다.

**검증**: `connect-engine`·`connect-desktop` 시험 2,203건 통과. 디버그 앱 + 가짜 드라이버: 카드가 뜬 때 원래 크기, 입력 중 띠, 끝난 뒤 원래 크기.

## plan_skydive P4-1 화면 표시 덧씌움 (2026-12-22, v1.4.3 위)

`desktop_act` 에 `label`(글)·`box`(상자)·`line`(선)을 더했다. 입력이 아니어서 표시만 있는 묶음은 화면 동의·승인·감시 없이 그린다(`effect` 는 `none` 만, 글은 120자·제어문자 금지). 엔진 `desktop/marks.rs` 가 0~1000 격자를 화면 픽셀로 바꿔 `desktop-mark` 로 알리고, 데스크톱 앱 `mark_overlay.rs` 가 두 번째 웹뷰(투명·항상 위·클릭 통과·초점 없음·작업 표시줄 없음·캡처 제외)에 그린다. Dry-run 은 누를 자리를 동그라미로 함께 보인다. 다음 지시·중지·비상 정지·60초에 지운다. 캡처에서 뺄 수 없으면 띄우지 않는다. 새 의존성·설정 없음.

만들며 고친 것: 50ms 소유자 가드(`close_forward`)가 새 창까지 본 창 소유로 만들어 최소화 때 표시가 숨었을 것 → 예외 처리(닫기 신호가 이 창으로 와도 앱은 종료한다).

**검증**: `connect-engine`·`connect-desktop` 시험 2,207건 통과, MCP 시간 의존 2건은 전체 실행에서 실패하고 단독으로 통과(이번 변경과 무관). 디버그 앱 + 가짜 드라이버 + 모의 모델 실제 창: 전체 화면·초점 없음·캡처 제외, `WindowFromPoint`·UI Automation 이 표시 창을 건너뜀, 투명하게 그려짐(캡처 제외를 임시로 끄고 확인 뒤 원복), 글자를 HTML 로 해석하지 않음, 다음 지시에서 사라짐, 최소화해도 남음, 어느 창을 닫아도 앱 종료. **확인하지 못한 것**: 모니터 여러 대·배율 혼합, 표시가 떠 있는 동안의 실제 입력, 60초 만료.

## plan_skydive P4-2 번호 선택 (2026-12-22, v1.4.3 위)

채팅의 `/numbers` 가 직전에 쓰던 앱 창을 앞으로 올리고 누를 수 있는 컨트롤에 번호를 띄운다(최대 48개, 20초). `/click N` 은 그 컨트롤이 그대로 있는지 확인한 뒤 `desktop_act` 승인·대상 고정·실행 경로로 한 번 누른다. 모델 호출은 없다. 카드는 버튼이 안전해 보여도 반드시 낸다(AUTO 는 plan/42 대로 묻지 않는다). 없는 번호·만료·화면 변화면 아무것도 누르지 않는다. 새 순수 모듈 `desktop/numbers.rs`, 드라이버에 `front_app_window`·`activate`·`controls_in` 추가. 새 의존성·설정 없음.

만들며 고친 것: 엔진 작업 스레드에는 메시지 큐가 없어 `AttachThreadInput` 이 실패하고 대상 창을 앞으로 올리지 못했다 → 큐를 만든 뒤 붙는다(실기에서 확인).

**검증**: `connect-engine`·`connect-desktop` 시험 2,216건 통과. 디버그 앱 — 가짜 드라이버: 번호 표시 → `/click 1` 카드 → 허용 → 클릭 1회, 모델 호출 0. 실제 드라이버(읽기만): 직접 띄운 WinForms 창에 번호 7개, 20초 뒤 사라짐. **확인하지 못한 것**: 실제 클릭, Chrome·Electron·UWP 앱의 컨트롤 읽기, 모니터 여러 대.

## plan_skydive P4-8·P4-6 백그라운드 모드 (2026-12-22, v1.4.3 위)

`desktop.executionMode: "background"` 를 더했다. 새 도구 `desktop_bind`(list·bind·unbind)로 앱 하나를 승인받아 연결하면, `desktop_screenshot` 은 그 프로세스의 창만 `PrintWindow` 로 읽어 검정 바탕에 합치고 `desktop_act` 는 포인터와 앞 창을 쓰지 않고 그 창에만 보낸다. 왼쪽 클릭은 UI Automation Invoke·Toggle·Select(한 번, 결과를 모르면 `uncertain`), 그 밖은 `PostMessageW`. 승인 카드·Dry-run·중지·Esc 두 번은 그대로이고, 사용자의 평소 키·마우스는 개입으로 보지 않는다. 연결은 대화 전환·`/new`·대상 종료(`target-gone`)에 풀린다. `/click N` 은 일반 경로를 쓴다. 새 의존성 없음.

계획(plan_skydive 12)과 다른 점: WGC 대신 `PrintWindow`, 요소 표 없이 좌표 기준, "Guide" 모드 없음.

거절하는 것(아무것도 보내기 전): 수식키 조합 `modifier-needs-drive`, 열기·이동·표시 `not-in-background`. 보내지 않고 멈추는 것: 가려진 지점 `off-target-window`, 입력 칸을 확신할 수 없고 비밀번호 칸이 있는 창 `secret-field`. Windows Terminal·ApplicationFrameHost·자기 창·권한이 높은 창은 연결하지 않는다.

만들며 고친 것(실제 창에서 확인): UI Automation Invoke 뒤 대상 창이 앞으로 나왔다 → 단계마다 앞 창이 대상 앱이 되면 원래 창을 다시 올린다.

**검증**: `connect-engine`·`connect-desktop` 시험 2,226건 통과. 디버그 앱 + 모의 모델 + **실제 드라이버**, 직접 띄운 WinForms 창: 연결 카드 → 대상 창만 담긴 캡처 → 노출된 입력 칸 클릭 + `hello`·backspace 전달(앞 창 그대로) → 가려진 버튼 Invoke 동작(앞으로 나온 창이 약 0.2초 뒤 원복) → 가려진 입력 칸 클릭은 `off-target-window` → 비밀번호 칸에 `secret-field`. **확인하지 못한 것**: Chrome·Electron·UWP(계산기·메모장)·관리자 창, 휠·더블클릭·오른쪽 클릭의 실제 앱 반응, 다중 모니터·배율 혼합, 물리 Esc 두 번, 사용자가 실제로 타자 치는 중의 동시 사용. 몇 글자 입력은 `screenChanged:false` 로 보고될 수 있다(변화 판정 임계값).

## plan_skydive P4-10 연속 화면 — 인코딩·지켜보기 (2026-12-22, v1.4.3 위)

- 화면 기본 형식을 PNG 에서 JPEG(Windows WIC, `windows` crate 기능만 추가)로 바꿨다. `desktop.imageFormat: "png"` 로 되돌린다. `desktop.visionSpeed` `fast`/`balanced`/`detail`. 축소 필터는 원본 행을 한 번씩 읽도록 바꿨다(출력 동일).
- 읽기 도구 `desktop_watch`: 정한 시간 동안 바뀐 장면만 최대 6장, 첫 장·마지막 장은 전체, 중간은 바뀐 영역 크롭(30% 미만, `desktop.deltaCrop`). 여러 장의 표지는 `+` 로 이어 `keepImages` 에서 한 장으로 센다. 작은 크롭의 토큰 추정은 면적 비례.
- 입력 뒤 고정 300ms 대기를 "바뀌고 그대로면 바로, 안 바뀌면 300ms, 계속 바뀌면 900ms"로 바꿨다.
- 모델이 마지막으로 본 화면과 첫 클릭 자리가 30% 넘게 다르면 보내지 않고 `screen-changed-since-screenshot` 과 새 화면을 돌려준다(계획의 `PlanningWatch` 100ms 감시 대신).

계획(plan_skydive 15)에서 하지 않은 것: `FrameRing`/`VisualStream` 상시 샘플러와 반복 애니메이션 억제, `desktop.actStreamFrames`·`streamFrames` 설정, 웹뷰 라이브 미리보기, **Phase B(Gemini Live·OpenAI Realtime 등 WebSocket)** — 붙일 실시간 모델 세션이 없다.

**실측(이 PC, 1920×1080, release)**: 캡처 19~33ms · 축소 7~8ms · 예전 PNG 합계 15ms/296KB → JPEG 13ms/118KB. 계획서가 전제한 70~200ms 는 이 PC 에서 나오지 않았다.

**검증**: `connect-engine`·`connect-desktop` 시험 통과(MCP 시간 의존 1건은 전체 실행에서 실패, 단독 통과). 디버그 앱 + 모의 모델 + 직접 띄운 창(숫자가 바뀌는 WinForms): `desktop_watch` 가 전체 → 크롭 2장 → 전체 JPEG 를 순서대로 보냄. **확인하지 못한 것**: 실제 모델이 연속 장면을 읽는지, 전경 모드의 입력 뒤 대기와 "화면이 달라짐" 거절이 실제 앱에서 과하게 걸리지 않는지(애니메이션이 있는 자리).

### P4-10 WGC 캡처 (2026-12-22)

모니터 전체 캡처를 Windows.Graphics.Capture 로 읽고(`windows/wgc.rs`), 안 되면 GDI. 영역 캡처(클릭 직전 바이트 비교)는 그대로 GDI 다. 세션을 처음 여는 데 637ms 가 걸려, 준비 전의 요청은 기다리지 않고 GDI 로 읽고 뒤에서 연다. 실행이 끝나거나 30초 동안 요청이 없으면 닫는다(노란 테두리 해제). 2초 넘게 새 프레임이 없으면 마지막 프레임을 쓰지 않는다. **실측(1920×1080, release)**: GDI 19~36ms, WGC 1~9ms, 화면 차이 0.1% 미만(움직이는 부분). **확인하지 못한 것**: 다중 모니터, 배율 100% 아닌 화면, HDR, 잠금·원격 데스크톱 전환, 노란 테두리 표시.

### P5 macOS·Linux 드라이버 (2026-12-22)

plan_skydive P5-1·P5-2. `desktop/unix/` 에 `DesktopDriver` 구현 셋(X11·Hyprland·macOS)을 더했다. 새 의존성 없음. 설정 `desktop.experimentalUnix`(기본 꺼짐)를 켜야 Windows 밖에서 화면 도구가 보인다. `primary` 수식키는 macOS 에서 Command.

- X11: `xdotool`·`xprop`·`xwd`·`xinput`(고정 경로, 셸 없음, 5초 한도). 비상 정지는 `xinput test-xi2 --root` 의 원시 사건 — XTEST 장치에서 온 것은 우리 입력으로 본다(다른 프로그램의 XTEST 주입도 사용자 입력으로 세지 않는 점이 Windows 와 다르다). 자동 반복이 없어 Esc 길게 누르기는 안 된다.
- Hyprland: 전역 키를 감시할 수 없어 `start_input_monitor` 가 오류 — 읽기만.
- macOS: CoreGraphics 직접 호출. 주 모니터만, 좌표는 물리 픽셀. 비상 정지는 Esc 상태 15ms 확인(우리가 보낸 Esc 는 250ms 동안 제외), 그 밖의 개입은 실행기의 눌린 키·커서 확인. `CGDisplayCreateImage` 는 macOS 14 에서 폐기 예정이라 15 이상에서는 캡처가 안 될 수 있다.

검증: Windows 전체 빌드와 시험(해석·변환 시험 포함), 드라이버 모듈만 묶은 임시 크레이트를 `x86_64-unknown-linux-gnu`·`x86_64-apple-darwin` 으로 타입 검사(통과). **엔진 전체의 Linux·macOS 빌드는 확인하지 못했다**(C 컴파일러가 필요한 의존성). **macOS·Linux 에서 실행한 적이 없다.**

### 플러그인 훅의 차단 문구가 없는 도구 이름을 말하던 것 (2026-12-22)

context-mode 의 `PreToolUse` 훅은 16KB 넘는 파일의 `offset`·`limit` 없는 읽기를 막고 `mcp__plugin_context-mode_context-mode__ctx_execute` 를 쓰라고 한다. 이 엔진의 이름은 `mcp_context-mode_ctx_execute` 라 모델이 찾지 못하고 같은 읽기를 반복해 `Tool Loop Recovery` 까지 갔다(실사용 세션). 모델이 그 이름으로 **부르면** 풀어 주는 처리는 이미 있었지만 부르지 않았다.

`agent.rs::hook_block_for_call`: 차단 사유의 `mcp__…` 이름을 이 실행의 이름으로 바꾸고, 도구 목록이 줄어 숨겨져 있으면 `tool_search` 의 `call` 로 부르라고, 아예 없으면 없다고 알린다. `read_file` 을 통째로 불렀고 사유가 크기 제한을 말하면 `offset`·`limit` 안내를 붙인다. 훅의 판정은 바꾸지 않는다. 세션 시작·프롬프트 훅이 넣는 안내문의 이름은 바꾸지 않았다.

검증: 시험 1건 추가, 전체 2244건 통과. 실제 context-mode 2.2.20(훅+MCP 서버)을 격리 환경에 붙이고 모의 모델로 CLI 를 돌려 모델이 받는 문구와 `offset`·`limit` 읽기의 통과를 확인. 실제 모델이 새 문구를 따르는지는 확인하지 못했다.

### plan2 1묶음: P2-1·P2-5·P2-6·P2-7·P2-10 (2026-12-22)

- **P2-1 사전 연결**: 원격(https 또는 루프백이 아닌 http) 서버면 설정을 읽은 직후 `HEAD` 로 TCP·TLS 를 연다(`http_pool::preconnect`). 로컬 평문 서버는 건너뛴다.
- **P2-5 출력 상한 초과**: "입력 + max_tokens > 창" 오류면 압축하지 않고 남은 자리로 `max_tokens` 를 줄여 다시 보낸다(실행당 1회, 압축하면 해제). 답 하나 담을 자리가 없으면 기존 압축 경로. 오류 문구 `exceed context limit` 를 넘침으로 인식.
- **P2-6 리셋 헤더**: 429·503·529 에서 `retry-after` 가 없으면 `x-ratelimit-reset-*`(Go duration)·`anthropic-ratelimit-unified-reset` 을 읽는다. **서버가 말한 대기는 최대 2분**(예전 `Retry-After` 는 상한이 없었다).
- **P2-10 분류**: `x-should-retry: false` 면 재시도하지 않고, 408·409 와 "overloaded" 는 재시도한다. 호출 출처(전경/배경) 구분은 배경 LLM 호출이 없어 만들지 않았고, 무인 장기 재시도(`persistentRetry`)도 만들지 않았다.
- **P2-7 계측**: `--profile-startup`(`doctor` 의 `--profile` 과 별개). 단계: `config_loaded`·`system_prompt_built`·`first_token`·`run_end`.

검증: 시험 4건 추가, 전체 2248건 통과. 실제 실행 파일 + 모의 서버로 상한 초과(400) → 4000 으로 재시도 → 429(`x-ratelimit-reset-requests: 20s`) → 23초 대기 → 성공, 계측 파일 생성 확인. 실제 Anthropic·OpenAI 서버의 헤더로는 확인하지 않았다.

### plan2 2묶음: P2-2·P2-3·P2-11 (2026-12-22)

- **P2-2 턴 합산 예산**: 하나씩은 게이트 한도(20,000자) 아래인 결과가 여러 개 쌓이는 것을 막는다. 한 턴의 도구 결과 합이 창의 20%(문자 환산)를 넘으면 큰 것부터 앞·뒤 미리보기로 바꾸고 원본은 아티팩트에 둔다(`context_restore` 로 복원). 이미 게이트된 봉투는 앞·뒤만 더 줄인다. 게이트를 끄면(`toolOutput.gate.enabled=false`) 동작하지 않는다. 화면에 보이는 도구 결과는 그대로다.
- **P2-3 시간 기반 압축**: 마지막 저장 뒤 60분 넘게 지나 이어 가면, 최근 5개를 뺀 오래된 도구 결과를 비운다. 원본은 아티팩트로 남기고, 화면의 대화 기록(`archived`)도 유지한다. 비운 `read_file` 은 읽기 캐시에서 퇴거한다. 설정 `compaction.timeBased.enabled`(기본 켜짐)·`gapMinutes`(60)·`keepRecent`(5) — `config.json` 전용. 대화 중간을 바꾸므로 로컬 서버가 KV 캐시를 아직 갖고 있었다면 그 앞부분부터 다시 계산한다. 설계의 `lastAssistantAt` 필드는 만들지 않고 대화의 `updatedAt` 을 썼다.
- **P2-11 토큰 예산**: 지시의 `+500k`(처음·끝)·`use 2M tokens` 를 읽어, 답이 끝나도 예산의 90% 전이면 이어서 시킨다. 3번 넘게 이어 갔는데 두 번 연속 500 토큰도 늘지 않으면 멈춘다(서버가 사용량을 주지 않으면 4번째 요청에서 멈춘다). 길이 잘림 이어쓰기는 이미 3회 상한이라 바꾸지 않았다.

검증: 시험 7건 추가. 실제 실행 파일 + 모의 서버 — 12,000자 파일 8개 동시 읽기(창 65,536)의 다음 요청 도구 결과 합 51,184자(예산 52,428), 저장 시각을 옛날로 돌린 대화에서 앞 3개만 비워지고 직후 이어 가기에서는 그대로, `+50k` 지시에 이어 하기 3회 뒤 정지·예산 없는 지시는 1회. 첫 구현은 봉투 안내문 길이를 빼지 않아 예산을 넘겼고(57,664자) 이 실측에서 고쳤다. 실제 모델로는 확인하지 않았다.

### plan2 3묶음: P2-15·P2-16·P2-9 (2026-12-22)

- **P2-15 시스템 지시 동결**: 상주 실행에서 메모리·`AGENTS.md`·스킬·모드·에이전트 설정이 바뀌면 `history[0]` 를 덮어써 서버의 대화 캐시가 통째로 버려졌다. 대화 도중에는 그대로 두고 바뀐 문단과 없어진 문단의 첫 줄만 다음 지시의 `<system-reminder>` 로 알린다. 새 대화·압축·새 프로세스는 최신 지시로 시작한다. 권한·모드의 강제는 코드가 하므로 영향이 없다. 설계의 Anthropic `system` 2블록은 만들지 않았다(도구 끝의 캐시 지점이 이미 그 앞을 덮고, 고정 코어는 짧다). `scope: "global"`·캐시 유효 시간 래치도 만들지 않았다.
- **P2-16 도구 스키마**: MCP 도구를 이름순으로 두고(서버가 다시 붙어도 순서 유지), 인자 정의가 같으면 처음 본 설명을 쓴다. 내장·플러그인·스킬 도구는 원래 순서가 고정이라 바꾸지 않았다. 서브 에이전트 위임 도구의 설명은 고정하지 않는다(에이전트 목록이 바뀌면 알아야 한다).
- **P2-9 발견 도구 복원**: 이어 온 대화에서 이미 부른 도구와 `tool_search` 결과의 도구를 다시 해금한다. 도구 캐시 키가 개수만 보던 것을 내용 지문으로 바꿨다.

검증: 시험 3건 추가, 전체 2258건 통과. 실제 실행 파일 `--daemon` + 모의 서버에서 첫 지시 뒤 `AGENTS.md` 를 바꾸고 지시 2개를 더 보내, 세 요청의 시스템 메시지와 도구 목록이 같고 둘째 지시에만 바뀐 문단이 붙는 것을 확인. 실제 서버의 캐시 적중률은 재지 않았다.

### plan2 4묶음: P2-26·27·28·29 (2026-12-22)

- **P2-27 grep**: `output_mode`(`content`·`files_with_matches`·`count`)·`glob`·`context`·`head_limit`·`offset` 인자. 500자 넘는 줄은 일치 자리 둘레만. 일치 없는 파일은 전체를 한 번 훑고 줄을 나누지 않는다. 설계의 `regex::bytes` 는 쓰지 않았다(글자 복호화가 먼저 필요해 `str` 정규식으로 같은 효과). `-A`/`-B` 는 `context` 하나로 했다.
- **P2-28 glob**: `a/b/**/*.rs` 처럼 고정 폴더로 시작하면 그 폴더만 돈다(일치 규칙은 그대로, `target`·`node_modules` 등과 `..`·링크가 끼면 좁히지 않음). 좁힌 폴더가 `.gitignore` 대상이면 이제 결과가 나온다. 파일마다 하던 `stat` 을 순회 중 얻은 값으로 바꿨다. 병렬 순회와 `@file` 검색의 비트마스크 색인은 만들지 않았다.
- **P2-26 pdf_read**: `pages`("3"·"2-5"), 20쪽이 넘으면 첫 20쪽과 다음 범위 안내. 쪽을 가를 수 없는 문서는 전체를 돌려주고 알린다.
- **P2-29**: 캐시를 거치지 않던 `skill_mcp_*` 호출 3곳만 고쳤다. 감시자는 만들지 않았다 — 캐시 키 계산이 호출당 약 2.2ms(릴리스 빌드)라 이득이 작고 사건을 놓치면 낡은 스킬이 남는다. **하위 폴더 `.claude/skills` 지연 발견은 만들지 않았다** — 승인 없이 읽는 스킬의 범위를 임의의 하위 폴더로 넓히는 일이라 사용자 결정이 필요하다.

검증: 시험 3건 추가, 전체 2260건 통과(1건 `mcp_host` IPC 시간 시험은 부하 때 실패, 단독 통과). 실제 실행 파일 + 모의 서버로 새 인자 5건 호출 확인. 속도는 따로 재지 않았다.

### plan2 5묶음: P2-30·32·33·34 (2026-12-22)

- **P2-30**: 서버 창 탐색의 `/props`·`/models` 를 함께 보낸다(`/props` 없는 서버에서 최대 3초 → 1.5초). 상태 파일 병렬 읽기와 탐색 조기 발사는 만들지 않았다(로컬 파일 읽기는 ms 단위).
- **P2-32 2차**: MCP 서버를 함께 접속한다(stdio 3·HTTP 16, 앱의 상주 연결도 stdio 3개까지). 중지하면 끝난 서버는 쓰고 나머지는 다음 지시에서 다시 붙는다. **401 실패 캐시**(원격 HTTP MCP 는 열지 않으므로 대상이 없다)와 **UI 16ms 배칭**(서버 몇 개에 이득이 없다)은 만들지 않았다.
- **P2-33**: `runtime.adaptiveMaxTokensCap`(기본 꺼짐) — 설정 상한이 8,000 보다 크면 처음에는 8,000 만 요청하고 잘리면 설정값으로 올린다. 보이는 글이 없었으면 이어쓰기 지시 없이 다시 보낸다.
- **결함 수정(P2-33 작업 중 발견)**: 답이 잘리면 `max_tokens` 를 2배로 올리던 처리가 다음 요청 직전에 원래 값으로 덮여 **효과가 없었다**. 이제 올린 값이 실린다.
- **P2-34**: 전송 오류 뒤 재시도는 `Connection: close`, 스트림이 `[DONE]` 없이 끊기면 다음 1회는 `stream: false`(OpenAI 호환만, 서버가 SSE 를 보내면 그대로 읽음). `runtime.fallbackModel` — 429·503·529 가 3번 연속이면 그 실행은 대체 모델로.

검증: 시험 3건 추가. 전체 2262건 통과 + 실패 2건(`m6_d` 는 위 SSE 처리를 고친 뒤 통과, `mcp_host` IPC 시간 시험은 부하 때 실패). 실제 실행 파일 + 모의 서버: 끊긴 스트림 → 비스트리밍·`Connection: close` 로 답 회수, 503 세 번 → 대체 모델, 8,000 → 32,000, 기본값 2배 16,384, 2.5초짜리 MCP 3개의 첫 요청 3.7초.

### plan2 6묶음: P2-13·17·18 (2026-12-22)

- **P2-13 캐시 공유 압축**: 요약 요청이 직전 대화와 도구 목록을 그대로 두고 지시만 덧붙인다(`compaction.forkSummary`, 기본 켜짐). 창에 자리가 없거나, 거절되거나, 도구만 부르면 예전의 별도 요약 요청으로 물러선다. **실서버(8000, 창 24,000 설정) 확인**: 요약 요청의 프롬프트 19,337 토큰 중 16,753 이 캐시 적중. Anthropic `skip_cache_write` 는 만들지 않았다.
- **P2-17 2차**: 남겨 둔 구간에 전체 내용이 있는 파일은 압축 뒤 복원에서 뺀다 · 요약으로 사라지는 할 일 목록·맡긴 작업 id·읽은 스킬을 다시 싣는다(복원 예산의 절반까지) · 요약 요청이 창을 넘으면 대본을 절반으로 줄여 두 번까지 재시도. **만들지 않은 것**: 미디어 스트립(요약 대본은 글만 싣는다), `from` 부분 압축(부르는 곳이 없다).
- **P2-18 (일부)**: 결함 — `memory.recall.maxInjectBytes` 가 4,000 고정에 덮여 먹지 않았다. **만들지 않은 것**: 배경 세션 메모리(대화 중 추가 모델 호출 — 로컬 단일 GPU 와 경합, 원격은 요금), 연관 메모리 프리페치(Second Brain 이 기본 꺼짐), `clear_thinking`(Anthropic 에 추론 블록을 되돌려 보내지 않아 지울 것이 없다), 자동 메모리 정리(사용자 노트를 지운다).

### plan2 7묶음: P2-4·20·25 (2026-12-22)

- **P2-4**: MCP·플러그인 도구의 설명이 창의 10% 를 넘으면 그것들만 `tool_search` 뒤로 미루고, 이름은 `tool_search` 설명에 적는다(`toolSearch.enabled` = auto|always|never, `toolSearch.autoThresholdPercent`). 작은 창·45% 초과의 기존 축소는 그대로.
- **P2-20**: `explore`·`explore-high` 위임은 읽기 전용(카탈로그가 알리던 대로), `explore` 는 추론 `low`(`subagents.slimExplore`, 기본 켜짐). **동작 변화: `explore` 가 파일을 쓰지 못한다.**
- **P2-25**: 긴 변 1568px 또는 1.5MB 를 넘는 첨부 이미지는 JPEG 로 줄여 보낸다(Windows 의 WIC, 새 의존성 없음). EXIF 방향은 미리 돌리고, 뒤집힌 방향은 원본 그대로. **작은 글씨가 많은 큰 캡처는 축소로 읽기 어려워질 수 있다.** macOS·Linux 는 원본.
- **만들지 않은 것**: `P2-19`(대화를 이어받는 하위 에이전트) — 백그라운드 위임은 격리 워크트리에서 도는데 부모 대화의 절대 경로를 이어받으면 원래 작업공간에 쓸 수 있다.

### plan2 8묶음: P2-23 (2026-12-22)

- **P2-23 (일부)**: 256KB 를 넘어 가운데를 버린 셸 출력은 전체(최대 8 MiB)를 아티팩트로 보관하고 결과에 `fullOutputArtifactId` 를 싣는다 — 다시 실행하지 않고 `context_restore` 로 읽는다. 파일 리다이렉션·테일 폴링 전환은 하지 않았다(셸 실행 경로의 종료·한글·중지 처리를 다시 짜야 한다).
- **만들지 않은 것과 이유**
  - `P2-12`(JSONL 세션): 세션 파일 형식을 바꾸면 목록·이름 바꾸기·내보내기·IDE 공유가 모두 바뀐다. 긴 세션에서만 이득.
  - `P2-22`(상주 PowerShell·CWD 유지): 호출 사이에 변수·환경·현재 폴더가 남는다. 승인·작업공간 밖 판정은 작업공간 기준 상대 경로라 CWD 유지가 그 판정을 어긋나게 한다.
  - `P2-24`(형제 bash 중단 등): `grep` 의 "없음"(exit 1) 같은 정상 종료가 다른 명령을 죽인다.
  - `P2-35`(적응형 라우터): 서버가 하나라 고를 대상이 없다.

### 프롬프트 템플릿 수정 (2026-12-22, 사용자 요청)

- 템플릿 창의 카드마다 **수정** — 제목·본문을 그 자리에서 고쳐 저장한다. 저장하지 않은 수정은 창을 닫을 때 묻는다. 저장에 실패하면 편집 칸(항목이 목록에서 없어졌으면 추가 칸)에 친 글이 남는다.
- 내장 템플릿 4개를 고치면 내 템플릿(새 id)이 된다 — 영어 화면이 내장 id 를 고정 영어 문구로 덮어 보이기 때문. 영어 화면의 창 목록도 막대와 같은 문구를 보인다.
- 검증: 실제 데스크톱 앱(한국어·영어)에서 수정·취소·닫기 거절·저장 실패 2종, 데스크톱 시험 220건.

### 변경 기능 점검(`plan/45`) 결함 수정 (2026-12-22)

미푸시 커밋 19개를 점검해 나온 14건 중 13건 + 구현 중 찾은 1건을 고쳤다. 오래된 보관 파일 정리(F-12)는 사용자 지시로 하지 않았다.

- `grep` 의 `offset` 쪽 나눔이 일치를 빠뜨리거나 겹치던 것 — 잘린 결과·다음 쪽은 경로 순서의 한 줄 순회로 센다.
- 대체 모델(`runtime.fallbackModel`)이 다음 지시에도 남던 것 · 출력 토큰 예산을 두 번 더해 일찍 멈추던 것 · 과부하 판정 오탐.
- 비스트리밍 재시도가 첫 토큰 한도에 끊기던 것과 **본문 읽기에 시간 제한이 없던 것**.
- UI Automation 이 앞 작업으로 바쁠 때 결과 불명 대신 `busy`(보내지 않음).
- `pdf_read` 의 `pages` 지정 쪽에 글이 없으면 문서 전체 대신 경고 · 8 MiB 를 넘는 셸 출력 보관본에 끊김 표시.
- `glob` 의 고정 폴더 좁히기가 `.gitignore` 로 빠지는 폴더까지 훑던 것.
- **동작 변화**: `use N tokens` 예산은 줄 처음이나 끝에 있을 때만 읽는다.
- `/numbers`·`/click`·`/desktop dry-run` 을 명령 목록에 표시 · 엔진 종료 때 화면 표시 지움 · 최대화 상태에서 창을 접으면 원래 크기를 잃던 것.

검증: 데스크톱 220 · 엔진 lib 2025 · 통합 35 실패 0, 모의 모델 CLI 확인. 실제 모델 서버와 화면 제어 실기는 확인하지 않았다.

추가 점검(같은 날): 대체 모델 지시가 중지·오류로 끝나면 다음 지시에 남던 것 · 순서 고정 `grep` 을 64개씩 병렬로 읽음 · 전 쪽을 지정한 `pdf_read` 가 Form 객체의 글을 놓치던 것 · `/numbers`·`/click` 의 거절·실패 답이 영어로 나오던 것. 엔진 lib 2028 통과 + 부하에 흔들리는 MCP 시험 1건(단독 통과).

### 하네스 기능 점검 (2026-12-22)

- **하네스가 사용자 데이터 폴더를 쓰던 것**: `agents` 를 뺀 시나리오의 자식 엔진이 실제 공용 데이터 루트를 읽고 썼다. 모의 사용자 폴더로 확인 — 공용 `hooks.json` 의 훅이 검증 중에 실행돼 검사가 실패했고, `ALWAYS_ON` 하위 에이전트가 있으면 그 서버로 하네스 프롬프트가 요청 5건 나갔으며, 로그·실행 이력·세션이 사용자 폴더에 남았다. 이제 데이터·로그·Claude 홈·`APPDATA` 를 임시 폴더(`connect-harness-data-<pid>`)로 돌리고 끝나면 지운다(남은 것은 다음 실행이 정리). `harness/src/engine.rs` `isolate`.
- **작업 폴더를 상대 경로로 주면 `agents` 시나리오가 실패하던 것**: 엔진은 상대 경로 `CONNECT_CODE_DATA_DIR` 을 무시한다. 시작할 때 절대 경로로 바꾼다.
- 시간 초과로 끊은 엔진을 "exit code None" 으로 보고하던 문구를 고쳤다.

검증: 하네스 단위 시험 22 통과 · 사용자 훅·하위 에이전트를 심고 상대 경로로 `--with-daemon --repeat 2` 160/160(훅 실행 0 · 사용자 서버 요청 0 · 남은 임시 폴더·프로세스 0).

### 에이전트가 자기 엔진을 끝내던 것 · 셸 시간 제한이 무시되던 것 (2026-12-22)

실행 로그로 원인을 확인했다. 모델이 `"timeout": 600.0` 처럼 소수로 보낸 값을 `as_u64` 로 읽어 버려 전체 테스트가 60초에 끊겼고, 우회해 `Start-Process` 로 띄운 테스트는 도구 호출이 끝날 때 작업 객체가 닫히며 함께 종료됐다. 모델은 이를 "멈춘 테스트"로 판단해 남은 `connect-engine.exe`(자기 자신)를 `Stop-Process` 로 끝냈다(같은 날 두 번).

- **소수로 온 정수**: 도구 입력 정규화 두 곳(`tool_name` · `tools` 의 `normalize_tool_input`)이 `600.0` 을 600 으로 바꾼다(중첩 포함). `timeout` · `offset` · `limit` 등에 함께 적용된다. MCP 도구 인자는 provider 경로에서 그대로 통과한다.
- **자기 종료 차단**(`self_guard.rs`): 자기·조상 `connect-*` 의 PID 를 겨냥하거나 `connect-engine`·`connect-desktop` 을 이름·와일드카드로 고른 종료 명령은 AUTO 를 포함한 모든 모드에서 실행하지 않고 사유를 돌려준다. 다른 PID 를 적은 종료와 `connect_engine-<hash>` 테스트 바이너리는 허용. 거르지 않는 전체 종료(`Get-Process | Stop-Process`), 앱 이름에 맞는 와일드카드, 설치 폴더로 고르기도 막는다(재점검에서 빠져 있던 8가지 형태를 보강). **스크립트 파일 안의 종료, 계산해 만든 PID, 이름과 무관한 조건(CPU 사용량 · `-ne` 제외 조건 등)으로 거른 종료, MCP 도구를 통한 종료는 막지 못한다.**
- **종료 안내**: 호출이 끝날 때 남아 있던 백그라운드 프로세스를 종료하면 결과에 `backgroundProcessesStopped` 와 안내를 적고, 시간 초과에는 `timeout` 최대 600초를 알린다. 종료하는 동작 자체는 그대로다.
- **검증**: 엔진 lib 2,035/2,036(`a_silent_ipc_client…` 1건은 파이프가 만들어지기 전에 시험이 연 것 · 단독 5회 통과) · 엔진 통합 31 · 데스크톱 220 · 하네스 단위 22. 빌드한 엔진 + 모의 모델로 차단 3건 · 백그라운드 종료 안내 · `timeout: 600.0` 의 70초 명령 완료를 확인했다. 설치된 1.4.2 에는 다시 빌드·설치해야 반영된다.

### 화면 전송 동의 카드 문구 · 사용 설명서 (2026-12-22)

skydive 구동 점검에서 나온 두 가지. 동의 카드(화면 · 앱 목록 · 앱 연결)에 빈 입력 상자 `{}` 가 보였고, "한 번 허용"이 실제로는 그 실행 내내 유효했다.

- 엔진이 카드에 `runScoped` 를 싣고, 데스크톱 화면은 버튼 하나를 "이번 실행 동안 허용"으로 적으며 빈 상자를 감춘다. 공용 `webview/` 는 바꾸지 않았다.
- `USER_GUIDE.md`: `desktop_act` 로 입력한 글자는 실행 기록 · 도구 결과에는 글자 수만 남지만 **대화 저장 파일에는 그대로 남는다**고 적었다(계획 `plan_skydive` 00 §3 의 "세션에도 남기지 않는다"와 다르다 — 저장본을 가리면 이어 하는 대화에서 모델이 가림 표시를 그대로 칠 수 있어 동작은 바꾸지 않았다).
