# Connect Code

내 컴퓨터나 내가 지정한 서버의 AI 모델로 코드를 읽고, 고치고, 명령을 실행하는 코딩 도우미입니다.
**AI 모델 서버는 들어 있지 않습니다.** OpenAI 호환 API 서버 또는 Anthropic API를 따로 준비하세요.

## 이 폴더의 파일

| 파일 | 무엇인가 |
|---|---|
| `ConnectCode-Desktop-Setup-<버전>.exe` | 설치 프로그램 (데스크톱 앱 + 명령줄) |
| `connect-code-<버전>.vsix` | VS Code 확장 (VS Code 1.98 이상) |
| `ConnectCode.Vs2022-<버전>.vsix` | Visual Studio 2022 확장 |
| `USER_GUIDE.md` | 사용 안내서 — 설치, 처음 실행, 실행 모드, 되돌리기 |
| `source-revision.md` | 버전별 변경 이력 |
| `connect-desktop.exe` · `connect-engine.exe` | 설치 없이 바로 실행하는 데스크톱 앱 · 명령줄 |
| 그 밖의 `connect-*.exe` 와 `webview` 폴더 | 개발·검증용. 쓰는 데에는 필요 없습니다 |

파일이 일부만 있으면 그 부분만 빌드한 것입니다.

## 설치

- **데스크톱 앱**: `ConnectCode-Desktop-Setup-<버전>.exe` 를 실행합니다. 화면을 그리려면 Microsoft Edge WebView2 런타임이 필요합니다(Windows 11에는 기본 포함).
- **VS Code**: 확장 화면의 `…` → **VSIX에서 설치** 에서 `connect-code-<버전>.vsix` 를 고릅니다.
- **Visual Studio 2022**: Visual Studio를 닫고 `ConnectCode.Vs2022-<버전>.vsix` 를 두 번 누릅니다.

설치한 뒤 설정에서 서버 주소와 모델 이름을 넣습니다. 자세한 순서는 `USER_GUIDE.md` 의 "2. 처음 실행"에 있습니다.

## 데이터가 저장되는 곳

- 프로그램: `%LOCALAPPDATA%\Programs\Connect Code` (설치할 때 바꿀 수 있습니다)
- 설정·API 키·대화·로그: `%USERPROFILE%\Connect Code` (데스크톱·명령줄·VS Code·Visual Studio가 함께 씁니다)

API 키가 든 `secrets.json` 과 `.env` 는 다른 사람에게 주지 마세요.
