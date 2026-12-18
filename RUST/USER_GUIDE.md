# Connect Code 사용 안내

Connect Code는 내 컴퓨터나 내가 지정한 서버의 AI 모델로 코드를 읽고, 고치고, 명령을 실행하는 코딩 도우미입니다.

**AI 모델 서버는 포함되어 있지 않습니다.** OpenAI 호환 API 서버(로컬 LLM 서버 등) 또는 Anthropic API를 따로 준비해야 합니다.

| 쓰는 방법 | 설치 파일 |
|---|---|
| 데스크톱 앱 + 명령줄(CLI) | `ConnectCode-Desktop-Setup-<버전>.exe` |
| VS Code 확장 | `connect-code-<버전>.vsix` (VS Code 1.98 이상) |

## 1. 설치

### 데스크톱 앱

1. `ConnectCode-Desktop-Setup-<버전>.exe`를 실행합니다.
2. 기본 설치 위치는 `%LOCALAPPDATA%\Programs\Connect Code`입니다.
3. 바탕 화면이나 시작 메뉴의 **Connect Code**로 실행합니다. 화면을 그리려면 Microsoft Edge WebView2 런타임이 필요합니다(Windows 11에는 기본 포함).

제거할 때는 앱을 먼저 종료한 뒤 Windows 설정의 앱 목록이나 설치 폴더의 `Uninstall.exe`를 씁니다.

### VS Code 확장

1. VS Code의 확장 화면에서 오른쪽 위 `…` → **VSIX에서 설치**를 고릅니다.
2. `.vsix` 파일을 선택하고 VS Code를 다시 불러옵니다.
3. 왼쪽 막대의 Connect Code 아이콘을 누릅니다.

## 2. 처음 실행

기본 서버 주소는 `http://127.0.0.1:8000/v1`입니다. 서버가 다른 곳에 있으면 먼저 바꿔야 합니다.

### 데스크톱 앱

1. 작업할 폴더를 지정합니다. AI는 이 폴더의 파일을 읽고 고칩니다.
2. 오른쪽 위 **⚙(설정)** 에서 **서버 주소**, **모델 이름**, 필요하면 **API 키**를 입력하고 저장합니다.
3. 아래 입력칸에 할 일을 적고 Enter를 누릅니다. 멈추려면 **⏹** 를 누릅니다.

### VS Code · Visual Studio 2022 확장 (Windows)

화면과 기능이 데스크톱 앱과 같습니다. 위 데스크톱 앱 설명을 그대로 따르세요. 작업 폴더는 IDE에서 연 폴더(솔루션 폴더)이고, 설정·API 키·대화도 데스크톱 앱과 함께 씁니다.

- 창이 좁으면 파일 탐색기가 접혀 있습니다. 📁 버튼으로 폅니다.
- VS Code에서는 확인창 대신 아래에 안내가 뜹니다. **같은 동작을 한 번 더** 하면 진행합니다(삭제, 저장 안 하고 닫기 등).
- Mac·Linux의 VS Code에서는 이전 방식의 확장이 동작합니다. 그 경우 설정은 VS Code의 `connectCode.*`이고 대화는 데스크톱과 공유되지 않습니다.

### 명령줄(CLI)

설치기가 데스크톱 앱 옆에 `connect-engine.exe`를 함께 설치합니다. PATH에는 등록되지 않으므로 전체 경로로 실행합니다(PowerShell 예).

```powershell
$cc = "$env:LOCALAPPDATA\Programs\Connect Code\connect-engine.exe"
$env:CONNECT_CODE_API_KEY = "<API 키>"   # 키가 필요한 서버만

& $cc doctor --output-format tty --base-url http://127.0.0.1:8000/v1 --model <모델 이름>
& $cc run "이 폴더가 무엇을 하는 프로젝트인지 설명해줘" --base-url http://127.0.0.1:8000/v1 --model <모델 이름> --output-format tty
```

- `--cwd <폴더>`: 작업할 폴더를 지정합니다. 생략하면 현재 폴더입니다.
- 전체 옵션은 `& $cc --help`로 봅니다. 도움말에 나오는 `connect-code-cli`는 `connect-engine.exe`를 말합니다.

API 키를 매번 입력하지 않으려면 `%USERPROFILE%\Connect Code\.env` 파일에 `CONNECT_CODE_API_KEY=<API 키>` 한 줄을 적어 둡니다. 이 파일은 키가 그대로 보이는 텍스트이므로 공유하지 마세요.

## 3. 실행 모드

**기본값은 AUTO입니다.** 파일 수정과 대부분의 명령이 묻지 않고 실행됩니다. 처음에는 **EDIT**를 권합니다.

| 모드 | 동작 | 이럴 때 |
|---|---|---|
| PLAN | 파일을 바꾸지 않고 분석하고 계획합니다 | 코드를 파악할 때 |
| EDIT | 파일을 바꾸거나 명령을 실행하기 전에 묻습니다 | 평소 작업 |
| MULTI-EDIT | 여러 하위 에이전트에게 나눠 맡깁니다 | 큰 작업 |
| RUN | 대부분 묻지 않고 진행하며, 위험하다고 판단한 동작은 확인합니다 | 맡겨 두는 작업 |
| AUTO | 대부분 묻지 않습니다. 삭제 같은 파괴적인 명령은 확인합니다 | 되돌릴 수 있는 환경 |

- 작업 폴더 밖에 쓰는 동작은 확인을 받습니다.
- 위험 판별은 명령 글자를 보고 하는 것이라 완벽하지 않습니다. **아무것도 바뀌면 안 될 때** CLI에서는 `--permission-mode readOnly`를 쓰세요.
- 승인 카드의 **한 번 허용**은 이번 한 번만, **항상 허용**은 같은 경로·명령을 다음에도 묻지 않습니다.

## 4. 되돌리기

AI가 바꾼 파일은 되돌릴 수 있습니다.

| 쓰는 곳 | 방법 |
|---|---|
| 데스크톱 | 되돌리기 버튼, 또는 입력칸에 `/undo` · `/redo` |
| VS Code · Visual Studio | 데스크톱과 같음 |
| CLI | 같은 작업 폴더에서 `& $cc run "/undo"` |

셸 명령이 바꾼 파일은 되돌리지 못하는 경우가 있습니다. 중요한 작업 전에는 git 커밋이나 백업을 해 두세요.

지금 어떤 모델·서버·모드·작업 폴더로 동작하는지는 입력칸에 `/status` 를 입력하면 나옵니다.

## 5. 데이터 저장 위치

| 내용 | 위치 (데스크톱 · CLI · VS Code · Visual Studio 공통) |
|---|---|
| 설정 | `%USERPROFILE%\Connect Code\config.json` |
| API 키 | `%USERPROFILE%\Connect Code\secrets.json` 또는 `.env`, 환경변수 |
| 대화 | `%USERPROFILE%\Connect Code\workspaces\…` |
| 실행 로그 | `%USERPROFILE%\Connect Code\logs` |

- 이전 VS Code 확장에서 나눈 대화(`%USERPROFILE%\.connect-code\sessions`)는 지워지지 않지만 새 화면에는 보이지 않습니다.
- 데스크톱·CLI의 데이터 폴더는 환경변수 `CONNECT_CODE_DATA_DIR`로 바꿀 수 있습니다.
- 작업 폴더에는 설정·상태 파일을 만들지 않습니다. 폴더 전용 정보(허용 규칙 등)도 `%USERPROFILE%\Connect Code\workspaces\…`에 저장합니다. 예전 버전이 만든 작업 폴더의 `.connect-code`는 지우지 않고 그대로 둡니다.

## 6. 문제가 생기면

| 증상 | 확인할 것 |
|---|---|
| 연결할 수 없다는 안내 | 서버가 켜져 있는지, 주소가 `/v1`까지 맞는지 |
| 401 오류 | API 키 |
| 모델을 찾을 수 없음 | 모델 이름. CLI는 `models` 명령으로 목록 확인 |
| 답이 중간에 끊김 | 서버 로그, 모델의 컨텍스트 크기 |
