# 37 — MCP 기능 동작 검증 (2026-08-07)

## 1. 무엇을 어떻게 검증했나

"MCP 사용 기능이 제대로 동작하는지" 확인 요청에 대한 결과다.

이 프로젝트에서 반복 확인된 사실 하나를 전제로 삼았다: **계획 문서의 "✅ 완료"와
통과하는 단위 테스트는 기능이 동작한다는 증거가 아니다.** 단위 테스트는 대개
자기 자신의 추상화를 상대로 돌기 때문에, 배선이 빠져도 초록으로 남는다. 그래서
세 층으로 나눠 검증했다.

1. **단위 테스트 재실행** — 회귀 여부 (3회 반복).
2. **실제 상호운용 구동** — 별도 프로세스로 띄운 **진짜 MCP 서버**에 대해
   `out/`에 컴파일된 **실제 출하 코드**(`McpStdioTransport` + `McpProtocolSession`)를
   붙여 전 구간 왕복. 양쪽이 공유하는 것은 JSON-RPC 와이어 포맷뿐이다.
3. **배선 감사** — 구현·테스트된 모듈이 실행 경로에서 실제로 호출되는지.

3번에서 결함을 찾았다.

## 2. 결과 요약

| 층 | 결과 |
| --- | --- |
| 단위 테스트 (root MCP 11파일) | **108/108 통과, 3회 동일** |
| 단위 테스트 (desktop) | 1/1 통과, 3회 동일 |
| **실 서버 상호운용 (신규)** | **28/28 통과, 3회 동일** |
| **배선 감사** | **모듈 2개가 호출자 0건 — 사실상 죽은 코드** |

## 3. 상호운용 구동 — 통과 항목 (28건)

하니스: `scratchpad/mcp/mcp-server.js`(독립 MCP 서버 프로세스) +
`drive.js`(실 코드 드라이버). 모드는 argv로 전달한다 — 아래 §5 참조.

**프로토콜 기본**

- `initialize` 버전 협상: 서버가 `2025-06-18` 응답 → 그대로 채택.
- 클라이언트가 목록 최신값(`2025-11-25`)을 먼저 제안.
- 구버전 서버(`2024-11-05`) 정상 협상 — 하위 호환 확인.
- 서버 capabilities 캡처(`tools.listChanged`, `logging`).
- `clientInfo`가 설정대로 전달.

**도구**

- `tools/list`가 `nextCursor`를 따라 **2페이지를 모두** 읽어 4개 수집.
- `tools/call` 결과 왕복 — 한글 문자열 `안녕 MCP` 무손실.
- 같은 세션에서 연속 호출(`sum` → 42).
- JSON-RPC **배치 응답**(한 줄에 배열) 정상 파싱.

**서버 → 클라이언트 방향**

- `roots/list` 요청에 실제 roots로 응답하고, 서버가 받은 값이 정확히 일치함을
  서버 쪽 기록으로 역검증.
- `notifications/progress` 2건 수신(토큰 `connect-1`, total 포함).
- `notifications/tools/list_changed` 핸들러 도달.
- `notifications/message` 로그 핸들러 도달.

**보안 경계**

- 클라이언트가 `sampling` capability를 **광고하지 않음**.
- 서버의 `sampling/createMessage` 요청을 **거부**하고, 코드가
  `-32601 METHOD_NOT_FOUND`(재시도 유도하는 `-32603`이 아님).
- 자식 환경변수 허용목록: `PATH` 전달, 무관한 변수 **차단**,
  `CONNECT_MCP_ENV_*` 패스스루는 접두사가 제거되어 도착.

**비정상 서버 방어**

- 커서를 반복하는 서버 → `MCP_TOOL_PAGINATION_LOOP`.
- 미지원 버전(`1999-01-01`) → `MCP_PROTOCOL_UNSUPPORTED`.
- 버전 필드 누락 → 같은 코드로 거부(무언의 진행 없음).
- 즉시 종료하는 서버 → `MCP stdio server exited with 3.`

**취소**

- `AbortSignal` 취소 시 `MCP_CALL_CANCELLED`로 즉시 거부.
- `notifications/cancelled`가 **진짜 JSON-RPC id**를 실어 보냄(서버 기록으로
  대조: `requestId=4`, 서버가 본 요청 id도 4). 진행률 토큰이 아니다.
- 취소 후에도 **같은 트랜스포트로 다음 호출이 정상 동작** — 취소가 자식을
  격리(quarantine)시키지 않는다.

## 4. 발견한 결함 — 안전 모듈 2개가 호출되지 않는다

### 4.1 사실

셸 검색으로 확정했다 (`src/`, `desktop/src/`, `cli.ts`, `extension.ts` 전체):

| 심볼 | 정의 위치 | 프로덕션 호출자 |
| --- | --- | --- |
| `assertLaunchZone` | `McpZonePolicy.ts` | **0** |
| `evaluateCrossZoneTransfer` | `McpZonePolicy.ts` | **0** |
| `evaluateZoneAvailability` | `McpZonePolicy.ts` | **0** |
| `getMcpZonePolicy` | `McpZonePolicy.ts` | **0** |
| `deidentifyQuery` | `McpQueryDeidentifier.ts` | **0** |

두 모듈을 참조하는 것은 **자기 자신의 테스트뿐**이다
(`mcp-zone-policy.test.ts` 13건, `mcp-query-deidentifier.test.ts` 11건 — 24건이
전부 통과하지만 아무것도 지키지 않는다).

### 4.2 왜 문제인가

`explan/30` §"Execution zones"는 이렇게 적고 있다:

> **The gate that matters is `evaluateCrossZoneTransfer`.** … 로컬에서 기밀
> 문서를 읽고 "그거 Context7한테 물어보자"로 이어지는 사슬이다. Local → internet
> 은 **비식별화·미리보기·승인**이 필요하고, 탐지된 비밀값은 즉시 거부된다.

즉 문서가 "가장 중요한 게이트"라고 지목한 함수가 **한 번도 호출되지 않는다.**
비식별화(`deidentifyQuery`)도 마찬가지다. 같은 문서가 `classifyMcpCall`에 대해서는
"**The operation policy now runs (P1-04)**"라고 배선 사실을 따로 명시했는데,
zone 쪽에는 그런 문장이 없다 — 설계는 기술됐지만 연결되지 않은 것으로 보인다.

`executionZone` 값이 쓰이는 곳은 실제로 두 군데뿐이고, 둘 다 게이트가 아니다:

- `McpLifecycle.ts:57-58` — `internet-isolated` 서버에는 workspace root를 보내지
  않는다 (실효성 있음, 유지).
- `McpLifecycle.ts:161` — 관리형 서버의 zone을 설정으로 바꿀 수 없다 (설정 검증).

기동 경로(`createTransport`, `McpLifecycle.ts:149-150`)는 `server.transport`만 보고
HTTP/stdio를 고른다. **zone을 보지 않는다.** 따라서 `evaluateZoneAvailability`가
`internet-isolated`를 "사용 불가"로 보고해야 한다는 서술(§4.4 불변식 7이 평범한
자식 프로세스로의 폴백을 금지한다는 근거까지 달려 있다)도 런타임에는 적용되지
않는다.

### 4.3 실제 노출 정도 (과장하지 않기 위해 확인함)

- **부모 게이트가 기본 꺼짐** — `integrations.mcp.enabled: false`.
  `McpBridgeTools.ts:115`에서 즉시 반환하므로, 사용자가 켜기 전에는 프로세스도
  네트워크도 발생하지 않는다.
- **기본 서버 2개는 관리형이 아니다** — 기본 설정의 `playwright`/`filesystem`은
  `npx -y @playwright/mcp@latest` 등 **custom 형태**이고 `managed`/`catalogId`/
  `executionZone` 필드가 없다. zone 정책의 대상이 아니며, "custom은 ask에서
  시작"하는 권한 모델을 따른다.
- **관리형 카탈로그의 사이드카는 설치되어 있지 않다** — `connect-mcp-playwright`,
  `connect-mcp-filesystem`, `connect-mcp-imagesorcery` 모두 PATH에 없다.

따라서 **오늘 당장 악용 가능한 경로는 좁다.** 그러나 문서가 보장한다고 적은
성질은 런타임에 존재하지 않는다. 관리형 카탈로그가 실제로 제공되는 시점에
게이트 없이 동작하게 된다.

### 4.4 확정하지 않은 것

이 두 모듈이 **의도적으로 미배선 상태로 남겨진 것인지**(카탈로그 사이드카가
아직 없으므로 배선할 대상이 없다는 판단), 아니면 배선을 빠뜨린 것인지는
판단하지 않았다. 문서에 "아직 연결되지 않았다"는 서술이 없다는 점만 사실로
적는다. 수정은 하지 않았다 — 어느 쪽인지가 설계 결정이기 때문이다.

## 5. 하니스가 겪은 일 하나 (허용목록 실증)

처음에는 서버 동작 모드를 `CONNECT_TEST_MODE` 환경변수로 넘겼는데, 모든 모드가
`happy`로 동작해 6건이 실패했다. 원인은 제품 결함이 아니라 **환경변수 허용목록이
제 변수를 걸러냈기 때문**이다(`MCP_CHILD_ENV_ALLOWLIST`에 없음). 모드를 argv로
바꿔 해결했다. 허용목록이 실제로 강하게 동작한다는 우연한 실증이 됐다.

## 6. 검증하지 않은 것

- **HTTP 트랜스포트**(`McpHttpTransport`) — stdio만 실 서버로 구동했다.
  Streamable HTTP의 `MCP-Protocol-Version` 헤더 요구는 코드에 있으나 미검증.
- **Desktop UI 경로** — 설정 화면(`IntegrationsSettingsPanel`)에서 서버를 추가해
  실제로 도구가 호출되는 전 구간은 구동하지 않았다.
- **관리형 카탈로그 서버 실동작** — 사이드카 미설치로 불가.
- `McpCapabilityPolicy`/`McpResultValidator`는 배선은 확인했으나(`McpBridgeTools`
  import + 호출) 실 서버 대상 구동은 하지 않았다.

## 7. 재현 방법

```text
단위:   npm run compile && node --test out/test/mcp*.test.js
상호운용: node scratchpad/mcp/drive.js      # 28 checks
배선 감사: grep -rn "assertLaunchZone\|evaluateCrossZoneTransfer\|deidentifyQuery" \
           --include=*.ts src/ desktop/src/ cli.ts extension.ts
```

## 8. 관련 문서

- `explan/30-mcp-protocol-zones-router-delegation.md` — §4.2에서 인용한 zone 설계.
- `explan/29-capability-manifest-and-mcp-operation-policy.md` — 배선된 operation policy.
- `src/engine/mcp/` — 검증 대상 구현.
