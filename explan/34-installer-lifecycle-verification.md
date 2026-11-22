# 34. Installer 산출물과 설치 수명주기 검증 (2026-08-06)

## 오프라인 빌드 입력 (2026-09-23)

`desktop/scripts/offline-installer.mjs`는 `gui:prepare:offline`에서 Electron 실행 파일,
Windows x64 ZIP, Python 런타임과 wheel 캐시를 준비한다. ZIP은 `@electron/get`이 공식
체크섬으로 검증한 뒤 로컬 manifest에 SHA-256을 기록한다. `gui:installer`는 그 manifest와
실제 ZIP을 대조하고, Electron 실행 파일·Python 캐시·Squirrel 도구를 확인한 뒤 npm의
offline 모드로 빌드한다. Forge의 `electronZipDir`는 준비된 ZIP을 직접 가리킨다.

`vendor-python-runtime.mjs --check-cache`는 고정 해시와 캐시를 대조하며 추출과 다운로드를
하지 않는다. `CONNECT_CODE_OFFLINE_BUILD=1`에서 빌드 중 캐시가 없어지거나 해시가 달라지면
빌드는 실패한다. `prepare-electron-runtime.mjs`도 같은 환경변수에서 누락된 실행 파일을
다운로드하지 않는다. 로그는 파일 경로·상태만 표준 출력에 남기며 영속 실행 로그는 없다.
서명 환경변수가 있으면 타임스탬프 서버 접속 가능성이 있어 `gui:installer`가 거부한다.
`gui:release`는 서명 가능한 기존 online installer 경로를 사용한다.

`gui:installer`로 배포 산출물을 만들고, 생성된 `CONNECTCode-Setup.exe`로 **실제 설치 →
실행 → 제거** 수명주기를 이 PC에서 수행했다. 그 과정에서 **정적 게이트가 전부 통과하는
상태로 숨어 있던 결함 2건**을 찾아 고쳤다.

## 1. clean VM은 수행하지 못했다

요청받았으나 이 환경에 수단이 없다. 추정이 아니라 확인한 사실이다.

| 수단 | 상태 |
| --- | --- |
| Windows Sandbox | `WindowsSandbox.exe` 부재 (기능 미설치) |
| Hyper-V | `Get-VM` 없음 (역할 미설치) |
| VirtualBox / VMware / QEMU / Vagrant / Multipass | 전부 미설치 |
| 현재 세션 | **비관리자** (`IsElevated: False`) |

활성화에는 관리자 권한과 **재부팅**이 필요하고, 재부팅은 이 세션을 종료시킨다.
사용자 결정에 따라 **설치 수명주기 검증으로 대체**했다.

**따라서 WV-02는 닫히지 않았다.** 닫힌 부분과 열린 부분을 구분해 기록한다.

| WV-02 구성요소 | 상태 |
| --- | --- |
| 패키지 바이너리가 기동한다 | ✅ `verify:launch` |
| 재시작이 사용자 데이터를 보존한다 | ✅ `verify:launch` |
| **설치가 동작한다** | ✅ 이번 검증 |
| **제거가 정리한다** | ✅ 이번 검증 (결함 수정 후) |
| **제거가 사용자 데이터를 보존한다** | ✅ 이번 검증 |
| 선행 런타임이 없는 깨끗한 머신에서 기동한다 | ❌ **여전히 미검증** — 이 PC엔 Electron/Node/빌드체인이 이미 있다 |

## 2. 발견한 결함 2건

### 2-1. 배포 바이너리가 GitHub을 게시자로 표기했다

```text
CompanyName    : 'GitHub, Inc.'
LegalCopyright : 'Copyright (C) 2015 GitHub, Inc. All rights reserved.'
```

`forge.config.ts`의 `packagerConfig`에 `win32metadata`와 `appCopyright`가 없어
**Electron 자신의 기본값을 그대로 물려받았다.**

영향은 표기 하나로 끝나지 않는다.

- Squirrel은 `CompanyName`으로 시작 메뉴 폴더를 정한다 → 앱이 **`GitHub, Inc` 폴더에
  설치됐다.** 사용자가 제품 이름으로 찾을 수 없다.
- 배포되는 산출물이 **타사에 저작권을 귀속**시킨다. GUI_Plan 14의 "상표·제품 문구 검토"가
  미완인 상태에서 나온 구체적 사례다.
- 나중에 Authenticode 서명을 붙이면 인증서의 게시자와 버전 리소스가 불일치한다.

**수정**: `release.config.ts`에 `DESKTOP_COMPANY_NAME` / `DESKTOP_COPYRIGHT`를 두고
`packagerConfig.win32metadata`와 `appCopyright`로 연결했다. 저작권 연도는 **고정값**이다 —
`new Date().getFullYear()`는 빌드한 날짜에 따라 바이너리 바이트를 바꿔 재현 가능 빌드
비교를 깨뜨린다.

검증(재패키징 후 실측):

```text
CompanyName    : 'sh-82-lee'
LegalCopyright : 'Copyright (C) 2026 sh-82-lee. All rights reserved.'
시작 메뉴       : …\Programs\sh-82-lee\CONNECT Code.lnk
GitHub, Inc 폴더: 없음
```

### 2-2. 제거가 바로가기를 남겼다

`desktop/src/main/squirrel.ts`:

```ts
if (squirrelCommand !== "--squirrel-uninstall") {
  spawn(updateExe, ["--createShortcut", exeName], { detached: true });
}
```

`--squirrel-uninstall`이면 **아무것도 하지 않고 종료한다.** 생성만 구현되고
`--removeShortcut`은 없었다. 파일 헤더도 "shortcut-**creation** flow"라고만 적혀 있었다.

결과: 제거 후에도 바탕화면과 시작 메뉴 바로가기가 **삭제된 디렉터리를 가리킨 채 남는다.**
오류도 로그도 나지 않고 모든 패키징 게이트는 초록이다 — 설치를 실제로 해 본 머신에서만
보인다.

**수정**: uninstall 분기에서 `--removeShortcut`을 spawn한다. 동시에
`--squirrel-obsolete`를 생성 대상에서 제외했다 — 그것은 업데이트 시 **물러나는** 버전에서
발생하므로, 거기서 생성하면 무의미하고 제거하면 방금 자리를 넘겨받은 새 버전의 바로가기를
지운다.

검증(수정 후 실제 제거):

```text
desktop shortcut  : removed
start-menu shortcut: removed
registry entry    : removed
userData          : 68 files 보존, connected-folders.json 해시 불변
```

회귀 고정: `desktop/test/unit/squirrel-events.test.ts` 7건. **반증** — uninstall 분기를
원래(결함) 형태로 되돌리면 정확히 2건("removes shortcuts on uninstall",
"touches no shortcut when the old version is retired")만 실패한다.

## 3. 남은 잔여물: `.dead` 마커

제거 후에도 `%LOCALAPPDATA%\CONNECTCode`에 `app-1.0.0`, `Update.exe`, `.dead`가 남는다.
`.dead`는 **Squirrel.Windows 자신의 은퇴 마커**다. 실행 중인 `Update.exe`가 스스로를 지울
수 없기 때문에 폴더를 남기고 마커로 표시한다. 이 앱의 결함이 아니라 upstream 동작이며,
재설치 시 대체된다. 우리 책임 범위(바로가기·레지스트리·사용자 데이터)는 전부 정리된다.

## 4. 사용자 데이터를 다루며 지킨 것

`%APPDATA%\connect-code-desktop`에는 **사용자의 실제 데이터**가 있었다(67개 파일, 27.8MB,
설정·연결 폴더·마이그레이션 백업 포함). 제거 검증이 이를 지울 가능성이 있으므로:

1. 검증 전 전체를 scratchpad에 백업(67/67 확인)
2. `desktop-settings.json` / `connected-folders.json` SHA-256 사전 기록
3. 제거 후 해시 대조 — `connected-folders.json` 불변 확인
4. 테스트가 만든 것만 정리(설치 폴더·바로가기·빈 게시자 폴더). 기준선에서 셋 다 부재였음을
   먼저 확인했다.

`desktop-settings.json` 해시는 바뀌었는데, 이는 **제거가 아니라 앱이 실행되며 쓴 것**이다.
설치 직후 자동 실행 시점에 발생했고 제거 전후로는 동일하다.

## 5. 실행한 검증

| 대상 | 결과 |
| --- | --- |
| `gui:installer` | Setup.exe 161MB / nupkg 160MB / RELEASES / SBOM 1188 components |
| `gui:verify:package` | **exit 0** — 보안 8/8, fuses 5/5, 서명 WV-01 명시 |
| `gui:verify:launch` | 통과 |
| 설치 → 실행 → 제거 (수정 전) | 결함 2건 발견 |
| 설치 → 실행 → 제거 (수정 후) | 전부 통과 |
| 설치된 앱에 대한 e2e | `code-pane-tabs.spec.ts` **7/7** |
| 패키지 e2e (staged) | 45 통과 / 16 skip / 0 실패 |
| desktop unit / component / contract / security | **604** / 102 / 20 / 5 |

`CONNECT_CODE_E2E_EXECUTABLE`을 추가해 e2e가 **설치된 사본**(`%LOCALAPPDATA%\CONNECTCode\
app-1.0.0\CONNECTCode.exe`)도 구동할 수 있게 했다. staged와 installed는 같은 주장이 아니다 —
전자는 빌드됐음을, 후자는 nupkg에서 풀려 설치기가 놓은 바이트가 동작함을 증명한다.

## 6. 이 검증이 주장하지 않는 것

- **clean VM 아님** — 선행 런타임 부재 조건은 미검증(WV-02 잔여).
- **서명 없음** — 두 산출물 모두 `NotSigned`. WV-01로 명시 처리되며 인증서 없이는 닫을 수 없다.
- **업데이트 경로 미검증** — 이전 버전에서의 Squirrel 업데이트/롤백은 두 번째 버전 산출물이
  필요하다.
