# 40. 네이티브 내장 도구 Phase 0~3 (2026-08-08)

`GUI_Plan/43`의 구현 기록. **새로 생기거나 의미가 바뀐 함수·클래스**를 남긴다.
요약은 `code-map.md` 최상단, 계획 자체는 `GUI_Plan/43-native-builtin-tools-plan.md`.

---

## 1. `src/engine/tools/impls/workspacePathGuard.ts` (신규)

`baseTools.ts:68-116`의 네 함수를 **한 글자도 바꾸지 않고** 옮겼다. 추출 자체가 목적이 아니라,
갭필 6종과 Office 도구가 base tools와 **같은 경계**를 강제하게 하는 것이 목적이다. 각자 근사
복제본을 갖는 쪽이 훨씬 흔한 결말이고, 그 복제본 중 하나만 틀리면 그게 탈출 경로가 된다.

| 함수 | 성격 |
| --- | --- |
| `workspacePath` `resolveWorkspaceRealPath` `verifyNoEscapingSymlinks` `isUnder` | 추출(동작 불변) |
| `workspaceRelative(root, target)` | 신규. 오류 문구용 상대 경로. §1.4(b) 절대 경로 금지 |
| `pathIdentity(target)` | 신규. `dev:ino:birthtime:kind` — 경로 문자열이 같아도 **다른 대상**인지 판별 |
| `assertParentUnchanged` / `WorkspacePathChangedError` | 신규. 검증↔커밋 사이 부모가 junction으로 교체되는 TOCTOU를 닫는다 |
| `assertPlainWorkspacePath(value, platform?)` | (1.8.0 S5) `workspacePath()` 첫 줄 · `UnifiedPatch` 사본이 부른다. `connect-data:` 접두사(모든 플랫폼)와 Windows 의 드라이브 문자 뒤가 아닌 `:`(대체 데이터 스트림)를 던진다 — 쓰기 · 편집 · 오피스 · FolderIndexer 가 가상 경로를 받지 않게 하는 자리 |
| `VIRTUAL_DATA_PREFIX` · `MANAGED_READ_ROOTS` · `isVirtualDataPath` · `virtualDataPath(root, …segments)` | (1.8.0 S5) 가상 경로 `connect-data:<attachments\|browser\|comfy>/…` 의 상수 · 판정 · 조립(표시용) |
| `parseVirtualDataPath(value)` → `{root, segments}` | (1.8.0 S5) 어휘 규칙만(fs 없음): NUL · 240자 · 맨 앞 구분자 · `:` · 빈/`.`/`..` 세그먼트 · 금지 문자 · 끝 점/공백 · `~숫자` · 예약 장치 이름 → `ManagedReadError(code)`. 존재 확인만 하는 곳(`BlockCompactor.imageFileExists`)이 따로 쓴다 |
| `resolveManagedRead(ctx, value, layers?)` → `ReadablePath` | (1.8.0 S5) 위 어휘 규칙 + `ctx.workspaceDataDir`(절대, 없으면 `E_NO_DATA_DIR`) 아래 관리 루트부터 단계마다 `lstat` 링크 거부(`E_LINK`), 데이터 폴더 · 관리 루트 · 대상의 `realpath` 포함(`E_ESCAPE`), 일반 파일 `nlink>1` 거부(`E_HARDLINK`). fs 오류는 코드만 남긴다(경로 없음). `layers` 는 시험 전용(제품 호출부는 넘기지 않음 — 정적 시험이 고정) |
| `resolveReadablePath(ctx, value)` → `{target, display, virtual}` | (1.8.0 S5) 읽기 예외를 받는 호출부의 입구: 가상 경로면 위 함수, 아니면 변하지 않은 `resolveWorkspaceRealPath(…, "read")` + `display = workspaceRelative`. 호출부: `read_file` · `read_media_file` · `file_info` · `list_dir` · `ConversationRuntime.readAttachmentImage` 뿐 |
| `readManagedFile(ctx, readable, {maxBytes?})` · `revalidateManagedRead(ctx, readable)` | (1.8.0 S5 후속 M1) 가상 경로의 내용은 경로를 다시 열어 믿지 않고 핸들에서 읽는다: `open` → `fstat`(bigint) 이 일반 파일 · nlink 1 · `ReadablePath.identity`(검사가 승인한 dev/ino/종류)와 같음 → 검사 재실행 → 핸들에서 `readFile`. `maxBytes` 초과는 `E_TOO_LARGE`(+`size`). 작업공간 경로는 예전과 같은 `readFile`. `revalidateManagedRead` 는 내용을 읽지 않는 `file_info` · `list_dir` 이 결과를 낸 뒤 같은 항목인지 다시 본다(`E_CHANGED`). 한계: 두 검사를 모두 맞춘 상위 폴더 정션 바꿔치기, `readdir` 도중의 바꿔치기(이름 · 크기만) — Node 에 `openat` 이 없다. 시험: `test/qa-s5-m1-handle-read.test.ts` |
| `managedDataDirFor(root)` | (1.8.0 S5) 해석기 `workspaceDataDir(root)` 를 try/catch 로 — 실패하면 `undefined`(가상 경로 읽기만 꺼지고 작업공간으로 물러나지 않음). `ToolExecutor` 가 컨텍스트 `workspaceDataDir` 를 이것으로 채운다. 시험: `test/qa-s5-connect-data.test.ts` |

`UnifiedPatch.ts`에도 근사 복제본이 남아 있다. **일부러 두었다** — `patch_file`은 동작 중인
변경 경로이고, 이번 작업이 그것을 건드려서 얻는 것이 없다.

**동작 불변 증명**: 추출 직후 root 1475건 전부 통과.

**반증 기록**: `isUnder`가 항상 `true`를 반환하도록 되돌렸을 때 —

- 전체 1508건 중 **junction 경계 테스트 1건만 실패**.
- 부수 발견: `base-gates` 162건은 **전부 통과**했다. 즉 base tools의 symlink 가드에는
  원래 회귀 테스트가 없었고, 이번에 추가한 테스트가 그 규칙의 유일한 보호막이다.

## 2. `src/engine/tools/impls/filesystemExtras.ts` (신규)

upstream `@modelcontextprotocol/server-filesystem`이 갖고 이 제품이 갖지 않았던 6종.
나머지는 기존 도구가 이미 상위 호환이라 **재구현하지 않았다**(한 가지 일에 두 도구가 생기고,
경로 버그가 살 곳이 두 곳이 된다).

| 도구 | 핵심 결정 |
| --- | --- |
| `file_info` | `stat`이 아니라 `lstat` — "이게 뭐냐"는 물음의 답은 symlink 자신이지 그 대상이 아니다 |
| `list_dir` | 500개 **페이징**. §1.4의 "거부, 절단 금지"는 *입력* 규칙이고, 큰 폴더는 정상이다 |
| `dir_tree` | 깊이 ≤5, 노드 2000. `.git`/`node_modules` 등 기본 제외(F-6)를 **"…skipped"로 표기** — "없다"와 "건너뛰었다"는 다른 사실이다. symlink 디렉터리는 나열하되 따라가지 않는다 |
| `move_path` | 덮어쓰기 없음. workspace root·자기 하위·EXDEV·잠금 거부. **case-only rename은 존재 검사보다 먼저 판정**한다 |
| `read_media_file` | 확장자가 아니라 **magic byte**. png/jpeg/gif/webp/bmp만, SVG·PDF는 문서 형식이라 거부. 180KB |
| `create_dir` | `write_file`은 부모를 만들지만 **빈 디렉터리를 만드는 입력이 없다**(F-2) — 그 증거를 테스트로 남겼다 |

### `move_path`의 case-only rename — 테스트가 잡은 순서 버그

처음 구현은 "목적지 존재 → 거부"를 먼저 검사했다. 대소문자 무시 파일시스템에서
`readme.md` → `README.md`는 **자기 자신이 목적지에 앉아 있는 것으로 보인다.** 그래서 정상적인
이름 변경이 전부 거부됐다. 지금은 case-only 여부를 먼저 판정하고, 그 경우에만
`pathIdentity` 비교로 "진짜 다른 파일이 있는가"를 묻는다. 실제 이동은 staging 이름을 거치는
2단계 rename이다(같은 엔트리로의 직접 rename은 일부 파일시스템에서 no-op).

## 3. `src/engine/tools/NativeToolProvider.ts` (신규)

**공급자 결정의 단일 출처.** 사용자에게는 불리언 하나(`tools.preferNative`)지만 이를 해석해야
하는 곳이 셋이다 — 네이티브 팩토리(등록 여부), `createMcpBridgeTools`(브리지 생성 여부),
통합 인벤토리(무엇이 살아 있는지 표시). 각자 해석하면 **양쪽 다 노출**되거나 **양쪽 다 사라진다.**

| 함수 | 역할 |
| --- | --- |
| `resolveEffectiveProvider(input)` | 순수 함수. 입력 조합 전체에 대해 전역(total) |
| `shouldRegisterNativeTools` / `isSupersededByNative` | 위 결과의 두 얼굴 |
| `managedServerReadiness(servers, opts)` | `preflightMcpServer`(동기)로 readiness 산출 — 그래서 등록 경로가 await 없이 §1.7 4행을 지킬 수 있다 |
| `resolveProviderForSettings` / `isSupersededByNativeForSettings` | 런타임이 쓰는 형태 |

영구 예외 2가지를 코드로 못박았다: **base tools는 결정 대상이 아니고**, **custom MCP 서버는
절대 억제하지 않는다**(도메인 판정이 catalogId 기반이라 custom에는 적용할 수도 없다).

fail-closed 방향이 중요하다 — readiness를 모르면 `not-ready`로 보고 **네이티브를 유지**한다.
"대체물이 고장났으니 기능을 없앤다"가 아니라 "대체물이 준비되어야만 넘긴다".

**§11.1 P-1 확인**: 출고 기본 `integrations.mcp.servers`는 `npx` 기반이고 `managed`/`catalogId`가
없다. 따라서 resolver는 기본 설정에서 **어떤 서버에도 매칭되지 않고** 항상 네이티브를 반환한다.
계획의 "filesystem 도메인을 갈라놓는다"는 문장은 카탈로그 병합이 생긴 뒤에만 참이다.

## 4. `src/cowork/office/ooxmlRead.ts` (신규) — G-04

`ooxmlValidator.ts`의 private reader를 **그대로 승격할 수 없었다.** 그 reader는 central
directory의 엔트리 수를 믿고, uncompressed size·CRC·압축비를 보지 않고, store가 아닌 모든
method를 deflate로 취급한다. **이 저장소가 방금 만든 바이트**를 검사하는 원래 용도에는 맞지만,
`excel_read`/`excel_edit_cells`는 사용자가 지목한 파일을 연다 — 입력의 성격이 바뀌었다.

| 한도 | 값 |
| --- | --- |
| 엔트리 | 4,096 |
| part | 64 MiB |
| 총 압축 해제 | 128 MiB |
| 압축비 | 100:1 |

거부 목록: 암호화·ZIP64·multi-disk·미지원 method·data descriptor 전용 크기·local↔central 이름
불일치·CRC 불일치·크기 불일치·정규화 후 중복 이름·`..`/절대경로/NUL 이름.

### worker를 만들지 않은 이유 (실측)

계획 §5.2는 "64MiB를 agent event loop에서 동기 inflate 하지 말라"며 취소 가능한 worker 또는
한도 하향을 요구했다. 벤치마크 결과:

```text
8 MiB   ratio 1028:1   inflate  6.6 ms
32 MiB  ratio 1029:1   inflate 24.1 ms
128 MiB ratio 1029:1   inflate 70.2 ms
maxOutputLength 초과 거부: 4.2 ms (출력 할당 없이)
```

128MiB 최대압축 폭탄이 **70ms**다. worker는 프로세스 경계와 취소 프로토콜을 70ms 때문에
추가하는 셈이 된다. `zlib`의 `maxOutputLength`가 **스트림 도중 거부**하므로 메모리 고갈 쪽도
닫힌다(node-shim에 이 옵션만 좁게 추가).

### 부수 효과 — 실제로 막힌 우회

`validateOfficePackage`의 금지 part 검사는 **이름 비교**다. 옛 reader는 이름을 원문 그대로
돌려줬으므로 `xl\externalLinks\x.xml`은 검사를 통과하고, 파일을 여는 애플리케이션은 속지
않았다. 이름 정규화가 그 검사를 비로소 의미 있게 만든다(테스트로 고정).

## 5. `src/cowork/office/xlsxBuild.ts` (추출) · `xlsxRead.ts` (신규)

`xlsxBuild`는 `xlsxExport.ts`에서 워크북 조립부를 옮긴 것. 옮기면서 셀을 **tagged union**으로
일반화했다 — export 경로는 텍스트뿐이었지만, 모델에게서 셀을 받는 도구는
`{type:"number",value:3}`과 `{type:"string",value:"3"}`이 달라야 하고 무엇보다 `"=CMD(...)"`가
**명백히 텍스트**여야 한다. **formula 셀 타입은 존재하지 않는다** — 이 writer에 넣을 수 있는
어떤 입력도 수식을 만들 수 없다. 동작 불변 증명은 기존 17건 무수정 통과.

`xlsxRead`의 세 가지 성질:

1. **수식을 평가하지 않는다.** `<f>`는 무시하고 캐시 `<v>`를 `cached:true`로 돌려준다.
2. **전역 정규식이 아니라 토큰 워커.** 셀 *값*에 `</v><v>`가 들어 있는 파일이 정확히
   전역 정규식을 속인다(explan/28이 rels 파싱에서 같은 교훈을 남겼다).
3. **걷기 전에 검사한다.** DOCTYPE·entity 선언·entity 참조·PI는 파서에 넘기지 않고 거부.
   깊이 64 · 요소 1,000,000 · 텍스트 32,767자.

날짜는 **내장 numFmt(14–22, 45–47)만** `isDate` 힌트를 붙이고 원시 serial을 그대로 준다.
커스텀 서식 판정은 Excel 서식 문법 구현이고, 틀리면 데이터를 조용히 잘못 라벨링한다.

## 6. `src/engine/tools/impls/office/officeTools.ts` (신규)

`excel_describe` `excel_read` `excel_create` `excel_edit_cells`. 게이트는 `tools.office.enabled`,
그리고 **등록 자체를 막는다** — 꺼진 기능이 도구 목록에 있으면 호출되고 실패한다.

`excel_edit_cells`가 사용자 파일을 바꾸는 유일한 도구라 §5.5 계약 10항이 전부 여기에 있다.
구현상 핵심은 **`<sheetData>`만 재생성**하는 것이다. 시트 XML을 앞·본문·뒤 세 조각으로 자르고
가운데만 다시 만든다. 열 너비·병합·조건부 서식·틀 고정은 **파싱조차 되지 않으므로** 보존된다.

| 규칙 | 구현 |
| --- | --- |
| 3. 수식 제거 보고 | `formulaRemoved: ["C2"]` — 수식이 값으로 바뀌면 워크북의 **동작**이 바뀐다 |
| 4. 공유/배열 수식 거부 | 한 셀만 고치면 나머지가 깨진다. raw XML에서 `t="shared|array|dataTable"` 검출 |
| 5. inlineStr | sharedStrings 인덱스를 건드리지 않는다 |
| 8. source hash 재검사 | commit 직전 mtime+size+sha256 재확인 → `OFFICE_SOURCE_CHANGED` |
| 9. path mutex | 두 편집이 같은 before-image를 읽고 두 번째 rename이 첫 번째를 **조용히 버리는** lost update 방지. queue 8 / 30초 / abort 가능 |

**반증 기록**: 규칙 4의 공유 수식 검사를 무력화했을 때 — 48건 중 **해당 테스트 1건만 실패**.

## 7. 기존 결함 정정

| ID | 내용 |
| --- | --- |
| **C-5** | `integrationInventory.ts`가 모든 커넥터의 `bridgeTool`을 `mcp_<id>`로 표시했다. 실제 이름은 `mcp_<id>_call`(`mcpToolName`) — **존재하지 않는 도구 이름**을 안내하고 있었다. 기존 단위 테스트가 그 오류를 그대로 고정하고 있어서 테스트도 함께 정정했다 |
| **F-3** | `move_path`가 `/undo` 스냅샷 대상이 아니었다. **양쪽 경로 모두** 기록한다 — source만 기록하면 복원이 파일을 되돌리는 대신 복제한다 |
| **F-11** | `superseded` 상태가 없어 대체된 서버가 `configured`로, 등록되지도 않은 브리지 도구 이름과 함께 표시됐다 |
| **C-2** | `ToolOutputTruncatorHook`(기본 20,000자)이 `excel_*`의 자체 한도보다 먼저 잘라 **페이징 안내까지 지웠다.** `excel_`/`ppt_`/`browser_` 접두를 보호 목록 기본값에 추가 |
| **F-1** | CLI는 `Settings.ts`를 거치지 않아 opt-in 키를 켤 방법이 없었다. `CONNECT_CODE_BROWSER_ENABLED` 등 env override 6개 추가 |

## 8. 계획과 다르게 결정한 것

| 계획 | 실제 | 사유 |
| --- | --- | --- |
| §1.5 "갭필·Office → Code + Cowork" | **Cowork 노출하지 않음** | `ToolVisibilityPolicy`가 Cowork를 도메인 도구 전용으로 못박고 있다(CW-020). `move_path`를 넣으면 문서 작업이 임의 파일을 옮길 수 있다 — 기존 보안 경계를 계획보다 우선했다 |
| §5.2 "취소 가능한 worker" | **동기 reader** | §4의 실측. 70ms에 worker를 붙이는 것은 복잡도만 늘린다 |
| §4.2 `read_media_file` 4 MiB | **180 KB** | 계획 자신의 F-5 결정을 따랐다(4MiB는 결과 한도의 20배) |

---

## 9. Phase 3 (PPT) — 2026-08-08 후속

### 9.1 `pptxBuild.ts` (추출 + 일반화)

`pptxExport.ts`의 writer를 옮기면서 explan/28이 "Not done"으로 남긴 2건을 해소했다:
`[이미지: …]` 텍스트 표기 → 실제 `<p:pic>` + media part, `[표 N행]` → 실제 `<a:tbl>`.
발표자 노트도 notesSlide part로 추가했다.

**구조 변경 1건**: 슬라이드 rels가 `SLIDE_RELS` **정적 const**였다 — 모든 슬라이드가 같은
레이아웃 하나만 참조했으므로 성립했다. 이미지가 붙는 순간 슬라이드마다 rels가 달라지므로
`slideRels(imageTarget, notesTarget)` 생성 함수로 바꿨다. 텍스트 전용 출력은 불변(21건 통과).

### 9.2 `pptxRead.ts` — prefix 조회 버그

`<p:sldId id="256" r:id="rId3"/>`에는 **local name이 `id`인 속성이 둘** 있다: 슬라이드 번호와
관계 키. `attr()`은 namespace prefix를 벗기고 local name으로 찾으므로 **먼저 나오는 것(번호)**을
반환했고, 모든 슬라이드가 관계 해석에 실패했다. `r:id`를 prefix까지 명시해 조회한다.

xlsx의 `<sheet name=".." sheetId="1" r:id="rId1"/>`가 같은 함정을 피한 것은 우연이다 —
`sheetId`는 `id` 앞에 공백이 없어 `(?:^|\s)` 앵커에 걸리지 않는다.

### 9.3 `xmlScan.ts` (공유 추출)

xlsx 리더의 토큰 스캐너를 pptx 리더가 그대로 필요로 했다. 스캐너가 둘이면 **XXE 가드가
빠질 자리도 둘**이 되므로 공유 모듈로 추출했다. 각 리더는 경계에서 `XmlScanError`를 자기
오류 타입으로 옮겨 담아 호출자가 보는 표면은 그대로다. 동작 불변 증명: 48건 통과.

### 9.4 이미지 게이트 (B3-3)

계획 수립 중 `readImageDimensions`를 **직접 실행해** 확인한 사실: 잘린 PNG·깨진 JPEG에
예외가 아니라 `{width:0, height:0}`을 반환한다. 게이트가 없으면 0×0 picture part가 만들어져
PowerPoint가 열지 못하는 덱이 된다.

**반증 기록**: 게이트를 제거하자 50건 중 해당 테스트 1건만 실패(나머지 2건은 같은 실행에서
드러난 별개 문제 — Phase 3이 도구 수와 오류 문구를 바꾼 것을 Excel 테스트가 아직 반영하지
못한 상태였고, 함께 정정했다).

### 9.5 검증

도구 3종 14건 + Excel 무회귀. 전체: root 1560/1561 · desktop 1016 · cowork 211.
등록 스모크: 57개 도구 중 신규 13종 전부 존재, base tools 무손상.

**한계(explan/28과 동일)**: PowerPoint 실물 렌더는 확인하지 않았다 — 구조 검증 ≠ 렌더 검증.
외부에서 만든 골든 fixture 판독도 아직 없다.
