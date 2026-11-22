# 41 — ComfyUI Image MCP 사이드카 (GUI_Plan 45 S2, 2026-08-09)

## 1. 무엇이 생겼나

로컬 ComfyUI 백엔드를 MCP 도구로 노출하는 **1차 개발 TypeScript 사이드카**다. 공급망 추가가
없고(`undici`는 이미 prod 의존성), python 런타임 번들을 기다리지 않아도 되는 유일한 신규
서버여서 GUI_Plan 45의 착수 순서에서 S2에 놓였다.

| 파일 | 역할 |
| --- | --- |
| `src/engine/mcp/ComfyUiEndpoint.ts` | endpoint 해석 — **loopback 전용** |
| `src/sidecars/comfyui/graph.ts` | 내장 text→image 그래프 생성, 워크플로 파일 파싱·자리표시자 치환 |
| `src/sidecars/comfyui/server.ts` | MCP 서버 본체 (stdio + in-process 양쪽) |

도구 3종: `comfy_status`, `comfy_list_workflows`, `comfy_generate_image`.

## 2. endpoint — 왜 문자열 검사가 아니라 URL 정규화인가

`resolveComfyUiEndpoint(raw)`는 판정 **전에** WHATWG `URL`로 정규화한다. 문자열을 그대로
검사하면 다음이 전부 통과한다.

```text
http://127.1          → URL 정규화 후 http://127.0.0.1
http://0x7f.1         → 같음
http://①27.0.0.1      → 전각 숫자가 접힘
```

정규화 뒤에 127.0.0.0/8 · `[::1]` · `localhost`만 허용하고, 그 외에 다음을 거부한다:
비-http(S) 스킴, 자격증명(`user:pass@`), 루트가 아닌 경로·쿼리·프래그먼트.

`ComfyUiEndpoint.ts`가 in-process 경로(`configureComfyUiServer({endpoint})`)와 자식 프로세스
경로(`COMFYUI_ENDPOINT_ENV`) **양쪽의 단일 판정자**다. 둘이 각자 검사하면 한쪽만 느슨해진다.

zone 정책에는 `loopback-only` 값을 새로 두었다(`McpZonePolicy.ts`) — 기존 `local`/`remote`
두 값으로는 "네트워크를 쓰지만 이 기계 밖으로 나가지 않는다"를 표현할 수 없었다.

## 3. 진행률은 WebSocket이 아니라 HTTP 폴링이다

ComfyUI는 진행률을 WebSocket으로 밀어 준다. 그러나 Node 20에는 전역 `WebSocket`이 없고,
그것 하나 때문에 의존성을 추가하지 않기로 했다. 대신 `/queue`와 `/history/{id}`를 1초 간격으로
읽는다.

**대가를 기록한다**: 노드 단위 진행률 대신 `Queued (n ahead)` / `Generating` / `Saving`
수준의 해상도만 얻는다. 폴링 자체는 `MAX_MISSING_POLLS`(5)로 묶여 있어, ComfyUI가 재시작되어
프롬프트를 잊으면 무한 대기 대신 그 사실을 말한다.

## 4. 내보내지 않는 것

이 서버의 출력은 **모델 컨텍스트로 들어간다.** 그래서 설계의 절반이 "무엇을 빼는가"다.

| 자리 | 빼는 것 | 이유 |
| --- | --- | --- |
| `comfy_status` | `/system_stats`의 `python_version`·`argv`·`os` | 파이썬 경로와 명령줄에 사용자 계정명과 설치 구조가 있다 |
| 생성 결과 | 절대 경로 | 워크스페이스 상대 경로(`.connect-code/comfy/<runId>/…`)만 반환 |
| 워크플로 이름 | 경로 조각 | `safeFileName`이 `basename` → 허용목록으로 한 조각으로 만든다 |

`comfy_status`는 도달 여부와 체크포인트 조회를 **분리해** 보고한다. 체크포인트만 실패하면
status 자체는 성공이고 `checkpointError`가 사유를 담는다 — 둘을 묶으면 "ComfyUI가 꺼졌다"와
"모델이 없다"가 같은 실패로 보인다.

## 5. 경계

| 상한 | 값 | 이유 |
| --- | --- | --- |
| 동시 실행 | 2 | 넘으면 **명시적으로 거절**한다. 대기 큐를 만들면 취소할 수 없는 대기가 생긴다 |
| 런 시간 | 기본 10분 / 최대 30분 | 넘으면 `/interrupt`를 보내고 끝낸다 |
| 이미지 수 | 16 / 런 | 넘는 분은 경고와 함께 건너뛴다 |
| 이미지 크기 | 32 MiB / 장, 128 MiB / 런 | 크기를 정하는 쪽이 상대다 |
| 워크플로 파일 | 1 MiB | 파싱 전에 막는다 |

**취소는 `/interrupt`까지 간다.** 답만 버리면 GPU는 계속 돈다. `notifications/cancelled`는
플래그만 세우고 실제 HTTP 호출은 폴링 루프가 한다 — 여기서 네트워크를 기다리면 그 루프가
돌아야 하는 메시지 펌프를 막는다.

## 6. 워크스페이스 루트

`roots/list`(서버→클라이언트 요청)로 받는다. 플래그로 받으면 워크스페이스를 바꿀 때마다
재시작해야 한다. 루트가 없으면 `comfy_generate_image`는 **제출조차 하지 않고**
`COMFY_NO_WORKSPACE`로 끝낸다 — 생성해 놓고 저장할 곳이 없다고 말하는 것은 GPU 시간을
버리는 일이다.

## 7. 테스트 (30건)

| 파일 | 건수 | 덮는 것 |
| --- | ---: | --- |
| `test/comfyui-endpoint.test.ts` | 5 | 정규화 후 판정, 자격증명·비-root 경로 거부 |
| `test/comfyui-graph.test.ts` | 7 | 7-노드 그래프 구성, 자리표시자 치환(정확히 숫자 토큰이면 숫자로, 아니면 텍스트 삽입) |
| `test/comfyui-server.test.ts` | 18 | 프로토콜(initialize/tools/list/cancel/unknown), 도구 3종, 취소·동시성·경로 탈출·비노출 |

서버 테스트는 `setComfyUiFetch` seam으로 HTTP를 대신하므로 실제 ComfyUI 없이 돈다.
`roots/list`는 **실제로 응답을 주고받아** 확인한다 — `roots`를 직접 세팅하면
`file:///D:/x` → `D:/x` 변환이 검사되지 않고, 거기가 바로 Windows 경로 버그가 사는 곳이다.

## 8. 관련 문서

- `GUI_Plan/45-local-stdio-mcp-architecture.md` §4·§5.1 — 상위 설계와 완료 기록.
- `GUI_Plan/46-unified-detailed-logging-plan.md` §30.3 — 이 테스트가 4차 작업에서 추가된 경위.
- `explan/38-local-mcp-execution-implementation.md` — 사이드카 번들·preflight 공통 구조.
- `explan/30-mcp-protocol-zones-router-delegation.md` — zone 서술(여기에 `loopback-only` 추가).
