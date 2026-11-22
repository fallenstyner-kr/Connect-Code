/**
 * 네트워크 실패를 **원인까지** 문자열 하나로 만든다 (48·49회차 QA).
 *
 * ## 왜 필요한가
 *
 * 48회차에 실측한 것: 같은 컴퓨터에서 같은 주소(`https://example.com`)로
 *
 *   curl                       → HTTP 200
 *   Node fetch (독립 실행)     → HTTP 200
 *   Chromium (playwright)      → HTTP 200, 본문까지
 *   앱 내장 web_fetch          → **fetch failed**
 *
 * 앱만 나가지 못했다. 그런데 도구가 돌려준 것도, 실행 로그에 남은 것도
 * `"fetch failed"` 한 줄이었다. 그것은 Node `fetch` 가 **모든** 전송 실패에 붙이는
 * 껍데기 메시지이고, 진짜 원인(`ECONNREFUSED` · `ENOTFOUND` · `CERT_HAS_EXPIRED` ·
 * `ERR_TLS_CERT_ALTNAME_INVALID` …)은 `error.cause` 에 있다.
 *
 * 그래서 원인을 특정하지 못한 채 회차가 끝났다. 이 모듈은 **다음 사람이 특정할 수 있게**
 * 만드는 것이다 — 동작을 바꾸지 않고, 이미 손에 있던 정보를 버리지 않는다.
 *
 * ## 왜 SafeFetch 를 고치지 않았나
 *
 * 원인이 피닝된 dispatcher 인지 다른 것인지 아직 모른다. 추정으로 보안 계층(DNS 리바인딩
 * 방어)의 동작을 바꾸는 것은 위험을 옮기는 일이지 고치는 일이 아니다. 먼저 보이게 한다.
 *
 * Log contract: none. 순수 함수이고 문자열 하나를 만드는 데만 쓰인다.
 */

/** `cause` 를 따라갈 최대 깊이. 순환 참조와 무한 중첩을 막는다. */
const MAX_CAUSE_DEPTH = 4;

/** 오류에서 사람이 읽을 수 있는 한 조각을 뽑는다 — `code` 가 있으면 그것을 앞세운다. */
function describeOne(error: unknown): string {
  if (error instanceof Error) {
    const code = (error as Error & { code?: unknown }).code;
    const codeText = typeof code === "string" && code.length > 0 ? `${code}: ` : "";
    return `${codeText}${error.message}`;
  }
  if (typeof error === "string") return error;
  try {
    return String(error);
  } catch {
    return "(unprintable error)";
  }
}

/**
 * 오류와 그 `cause` 체인을 ` <- ` 로 이어 한 줄로 만든다.
 *
 * 예: `fetch failed <- ECONNREFUSED: connect ECONNREFUSED 104.20.23.154:443`
 *
 * 같은 문구가 반복되면(래퍼가 메시지를 그대로 물려받는 경우) 한 번만 남긴다 — 줄이
 * 길어지기만 하고 알려 주는 것이 없다.
 */
export function describeFetchFailure(error: unknown): string {
  const parts: string[] = [];
  let current: unknown = error;
  for (let depth = 0; depth <= MAX_CAUSE_DEPTH && current !== undefined && current !== null; depth += 1) {
    const text = describeOne(current);
    if (parts[parts.length - 1] !== text) parts.push(text);
    current = current instanceof Error ? (current as Error & { cause?: unknown }).cause : undefined;
  }
  return parts.join(" <- ");
}
