/**
 * Secret masking for anything written to the execution log (GUI_Plan 46 §23, S10-A).
 *
 * ## 로그 계약 (이 파일이 로그에 대해 보장하는 것)
 *
 * - 이 모듈은 **로그에 쓰이기 직전의 문자열만** 변환한다. 프로그램 동작·반환값·제어 흐름에
 *   영향을 주지 않으며, 어떤 입력에도 예외를 던지지 않는다.
 * - `ExecutionLogStore.record()`가 모든 `summary`/`detail`에 대해 이 함수를 호출한다.
 *   새 로그 필드를 추가하는 코드는 **반드시 이 경로를 지나야 한다** — 우회하는 쓰기 경로를
 *   만들지 않는다.
 *
 * ## 왜 다시 썼는가 — 측정된 결함
 *
 * GUI_Plan 46 §23은 종전 규칙 3개를 실제 비밀 형태 16종에 통과시켜 **3/16**만 마스킹된다는
 * 것을 측정했다. 단순 누락이 아니라 두 개의 구조적 결함이 있었다.
 *
 *  1. **Anthropic 키가 통과했다.** 종전 패턴은 `sk-[A-Za-z0-9]{8,}`이라
 *     `sk-ant-api03-…`에서 `sk-` 다음 `ant`(3자)가 하이픈에 끊겨 8자 요건을 못 채운다.
 *     이 프로젝트는 `anthropic` engine을 공식 지원한다(AGENTS.md §8.5) — 지원하는
 *     provider의 키 형식이 마스킹되지 않았다.
 *  2. **JSON 형태가 통과했다.** `\bapi_key\b\s*[:=]` 는 `api_key: v`는 잡지만
 *     `"api_key":"v"`는 못 잡는다(이름과 콜론 사이의 닫는 따옴표). 그런데 도구 입력·결과는
 *     `JSON.stringify`된 뒤 이 함수를 지나므로, **실제로 로그에 흐르는 형태가 정확히 그
 *     미탐 형태였다.**
 *
 * ## 설계 — 이름이 1차, 형태가 2차 (D-21)
 *
 * 값의 생김새를 열거하는 경쟁은 이길 수 없다. 새 provider가 새 접두사를 들고 나오면 규칙은
 * 항상 뒤처진다. 그래서 **필드 이름**이 비밀을 뜻하면 값의 형태와 무관하게 지운다. 형태
 * 기반 규칙은 이름이 없는 자리(자유 텍스트에 붙여 쓴 토큰)를 위한 최후 방어선이다.
 *
 * 그리고 이 모듈은 **1차 방어가 아니다.** 1차 방어는 애초에 값을 로그에 넣지 않는 것
 * (§2 D-6 "요약은 기록하되 내용은 기록하지 않는다")이고, 여기는 그래도 새어 들어온 것을
 * 잡는 그물이다. 그물이 촘촘하다는 이유로 값을 넣기 시작하면 순서가 뒤바뀐다.
 *
 * ## 과잉 마스킹도 결함이다
 *
 * 로그 전체가 `[REDACTED]`가 되면 분석이 불가능해지므로 그것도 실패다. 테스트는 양성
 * 표본(반드시 마스킹)과 **음성 표본(마스킹되면 실패)** 을 함께 고정한다.
 */

export const REDACTED = "[REDACTED]";

/*
 * ## 이름 매칭의 두 등급, 그리고 왜 낱말 경계(`\b`)로는 안 되는가
 *
 * 첫 구현은 `\b(secret|token|…)\b`였고 `aws_secret_access_key=…`를 놓쳤다(테스트가 잡았다).
 * `_`는 낱말 문자이므로 `_secret`의 앞에는 `\b`가 성립하지 않는다. 그런데 실제 로그에 나오는
 * 이름은 대부분 이 형태다 — `OPENAI_API_KEY`, `AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN`.
 *
 * 그래서 **식별자를 구분자(`_`·`-`·`.`)로 쪼갠 뒤 비밀 낱말이 그 중 한 조각과 정확히 일치**할
 * 때만 맞춘다. 이것이 접두·접미가 붙은 이름을 잡으면서도 `maxOutputTokens`(조각이 `Tokens`,
 * 복수형이라 불일치)와 `tokenEstimateUsed`(`token` 다음이 구분자가 아니라 대문자 E)를 살린다.
 *
 * 등급을 둘로 나눈 이유는 이 저장소의 실제 로그다. `token`은 비밀 이름이기도 하고
 * `tokenBudget`·`tokenEstimateUsed` 같은 **사용량 카운터**의 이름이기도 하다. 카운터를 지우면
 * 비용·컨텍스트 분석이 불가능해지므로, 애매한 이름은 **값이 문자열일 때만** 지운다 —
 * 숫자는 API 키가 아니다.
 *
 * 남는 한계(문서화): 숫자로만 된 세션 토큰(`{"token":123456789}`)은 마스킹되지 않는다.
 * 이 저장소가 그런 값을 로그에 넣는 경로는 확인되지 않았고, 카운터 오염의 실측 비용이 더 크다.
 */

/*
 * ## 이름 판정은 정규식이 아니라 코드로 한다 — 측정된 ReDoS 때문
 *
 * 첫 구현은 접두·접미 조각을 정규식 안에서 `(?:[A-Za-z0-9]+[_.-])*` 로 표현했다. 이것은
 * `(a+)*` 형태의 중첩 수량자이고, 구분자가 없는 긴 문자열에서 파국적 백트래킹을 일으킨다.
 * **실측: 200 KB 입력 하나에 17초.** 이 함수는 모든 로그 쓰기 경로 위에 있으므로, 큰 도구
 * 결과 하나가 에이전트를 17초 멈추게 한다 — 로그가 기능을 망가뜨리는, 정확히 피해야 할 형태다.
 *
 * 그래서 정규식은 **식별자를 한 번에 통째로 잡는 선형 패턴**만 쓰고, "그 이름이 비밀인가"는
 * `classifyName()` 이 평범한 문자열 처리로 판정한다. 부수 효과로 판정 규칙이 정규식보다
 * 훨씬 읽기 쉽고 단위 테스트가 쉬워졌다.
 */

/** 값의 형태와 무관하게 비밀인 조각 조합. 단일 조각 또는 인접한 2조각 구(phrase). */
const STRONG_PHRASES: ReadonlyArray<readonly string[]> = [
  ["password"], ["passwd"], ["pwd"], ["secret"], ["credential"], ["credentials"],
  ["authorization"], ["bearer"], ["cookie"], ["apikey"],
  ["api", "key"], ["access", "token"], ["refresh", "token"], ["id", "token"],
  ["auth", "token"], ["client", "secret"], ["private", "key"], ["session", "key"],
  ["signing", "key"], ["encryption", "key"],
];

/**
 * 비밀일 수도, 사용량 카운터일 수도 있는 조각.
 *
 * 이 저장소는 `tokenBudget`·`tokenEstimateUsed`·`maxOutputTokens` 를 로그에 싣는다. 이름만
 * 보고 지우면 비용·컨텍스트 분석이 불가능해지므로, **값이 문자열일 때만** 지운다 —
 * 숫자는 API 키가 아니다. (`tokens` 복수형은 조각이 달라 아예 걸리지 않는다.)
 */
const WEAK_SEGMENTS: readonly string[] = ["token"];

/**
 * 식별자를 의미 조각으로 쪼갠다.
 *
 * 구분자(`_ - .`)와 camelCase 경계를 모두 쓴다. 둘 중 하나만 쓰면 실제 이름의 절반을 놓친다:
 * env 형식은 `AWS_SECRET_ACCESS_KEY`, JSON 형식은 `apiKey` 다.
 */
export function nameSegments(name: string): string[] {
  return name
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .split(/[_.\-\s]+/)
    .filter((part) => part.length > 0)
    .map((part) => part.toLowerCase());
}

function containsPhrase(segments: readonly string[], phrase: readonly string[]): boolean {
  for (let i = 0; i + phrase.length <= segments.length; i += 1) {
    if (phrase.every((word, offset) => segments[i + offset] === word)) return true;
  }
  return false;
}

/** 이 필드 이름이 비밀을 담는가, 그리고 어느 등급인가. */
export function classifyName(name: string): "strong" | "weak" | "none" {
  const segments = nameSegments(name);
  if (segments.length === 0) return "none";
  // 구분자 없이 한 낱말로 붙여 쓴 형태(`apikey`)도 조각 하나로 들어온다.
  if (STRONG_PHRASES.some((phrase) => containsPhrase(segments, phrase))) return "strong";
  if (segments.some((segment) => WEAK_SEGMENTS.includes(segment))) return "weak";
  return "none";
}

/** 값이 순수 숫자인가 — 숫자는 비밀로 취급하지 않는다(위 WEAK_SEGMENTS 주석 참조). */
function isNumericValue(raw: string): boolean {
  return /^-?\d+(?:\.\d+)?$/.test(raw.trim());
}

/** 식별자 한 조각. 길이를 묶어 병적인 입력에서도 선형을 유지한다. */
const IDENT = "[A-Za-z0-9_.\\-]{1,120}";

/**
 * 이름=값 형태를 형식별로 잡는다.
 *
 * 형식별로 나눈 이유: 하나의 정규식으로 합치면 어느 형식이 깨졌는지 반증할 수 없다.
 * 규칙 하나를 되돌렸을 때 테스트 한 건만 실패해야 한다(GUI_Plan 46 §23.4 반증 절차).
 *
 * 모든 패턴은 중첩 수량자가 없다. 값 부분의 인용 문자열 대안(`"(?:\\.|[^"\\])*"`)은 한 겹이라
 * 선형이다.
 */
const VALUE = `("(?:\\\\.|[^"\\\\])*"|'(?:\\\\.|[^'\\\\])*'|[^,}\\]\\s]+)`;
const DELIMITED_VALUE = `("(?:\\\\.|[^"\\\\])*"|'(?:\\\\.|[^'\\\\])*'|[^\\s,;&]+)`;
// A URL's scheme is itself a nonsensitive name:value match. Mask parameters first so that
// outer match cannot swallow them. Preserve enclosing JSON/HTML quotes and fragment boundaries.
const URL_PARAMETER_VALUE = `("(?:\\\\.|[^"\\\\])*"|'(?:\\\\.|[^'\\\\])*'|[^\\s,;&"'#<>]+)`;

interface NameRule {
  id: string;
  pattern: RegExp;
  /** 이름·값을 뽑아내는 위치. `replace` 콜백이 이 인덱스로 그룹을 읽는다. */
  apply(match: RegExpMatchArray): string;
}

/** 값 문자열을 등급에 맞게 마스킹하거나, 그대로 둔다. */
function maskValue(name: string, value: string): string | undefined {
  const grade = classifyName(name);
  if (grade === "none") return undefined;
  const quote = value.startsWith('"') ? '"' : value.startsWith("'") ? "'" : undefined;
  if (grade === "weak") {
    // 애매한 이름은 문자열 값만. 숫자 카운터는 살린다.
    if (!quote && isNumericValue(value)) return undefined;
  }
  return quote ? `${quote}${REDACTED}${quote}` : REDACTED;
}

const NAME_RULES: readonly NameRule[] = [
  {
    id: "url-parameter",
    pattern: new RegExp(`([?&#])([A-Za-z0-9_.%\\-]{1,360})(=)${URL_PARAMETER_VALUE}`, "gi"),
    apply: (m) => {
      let name = m[2];
      try { name = decodeURIComponent(name); } catch { /* malformed names retain the literal policy */ }
      const masked = maskValue(name, m[4]);
      return masked === undefined ? m[0] : `${m[1]}${m[2]}${m[3]}${masked}`;
    },
  },
  {
    // JSON / YAML 인용 키:  "api_key": "v"  |  'AWS_SECRET_ACCESS_KEY' : 'v'  |  "password": null
    id: "json-field",
    pattern: new RegExp(`(["'])(${IDENT})\\1(\\s*:\\s*)${VALUE}`, "gi"),
    apply: (m) => {
      const masked = maskValue(m[2], m[4]);
      return masked === undefined ? m[0] : `${m[1]}${m[2]}${m[1]}${m[3]}${masked}`;
    },
  },
  {
    /*
     * 헤더 / env / 쿼리 / 산문:  Authorization: Bearer v  |  AWS_SECRET_ACCESS_KEY=v  |  ?api_key=v
     *
     * `i` 플래그가 정확성 요건이다. 대소문자를 구분하면 `authorization: bearer abc123` 에서
     * 스킴 낱말 `bearer`가 매치에 포함되지 않고, 매치 전체를 `name: [REDACTED]`로 바꾸는 순간
     * 뒤에 남은 ` abc123`이 그대로 로그에 남는다 — 마스킹한 것처럼 보이면서 토큰이 새는,
     * 가장 나쁜 형태의 실패다.
     *
     * 값에서 `&`를 제외해 쿼리 스트링의 다음 파라미터까지 삼키지 않는다.
     */
    id: "delimited-field",
    pattern: new RegExp(`(?<![A-Za-z0-9_.\\-])(${IDENT})(\\s*[:=]\\s*)(?:(?:Bearer|Basic|Token|Digest)\\s+)?${DELIMITED_VALUE}`, "gi"),
    apply: (m) => {
      const masked = maskValue(m[1], m[3]);
      return masked === undefined ? m[0] : `${m[1]}${m[2]}${REDACTED}`;
    },
  },
  {
    // 명령행 플래그:  --token v  |  --api-key=v
    // 도구 로그는 셸 명령을 요약하므로 자격증명이 플래그로 들어오는 경로가 실제로 있다.
    id: "cli-flag",
    pattern: new RegExp(`(--)(${IDENT})([=\\s]+)${DELIMITED_VALUE}`, "gi"),
    apply: (m) => {
      const masked = maskValue(m[2], m[4]);
      return masked === undefined ? m[0] : `${m[1]}${m[2]}${m[3]}${REDACTED}`;
    },
  },
];

/**
 * 알려진 토큰 형태.
 *
 * 이름 없이 자유 텍스트에 놓인 값을 위한 2차 방어선. 접두사가 있는 것만 넣는다 —
 * 접두사 없는 고엔트로피 문자열을 잡으려 하면 해시·base64 데이터·UUID까지 지워
 * 과잉 마스킹이 된다.
 */
const SHAPE_RULES: ReadonlyArray<{ id: string; pattern: RegExp }> = [
  // OpenAI 계열. 하이픈/밑줄을 문자 **클래스**에 넣어 `sk-proj-…`·`sk-ant-api03-…`를 함께
  // 잡는다. 종전 규칙(`sk-[A-Za-z0-9]{8,}`)이 Anthropic 키를 놓친 원인이 이 누락이었고,
  // 중간 구현에서 쓴 `(?:[A-Za-z0-9]+[-_])*` 는 중첩 수량자라 ReDoS였다. 단일 클래스가
  // 두 문제를 함께 없앤다.
  { id: "openai-sk", pattern: /\bsk-[A-Za-z0-9][A-Za-z0-9_-]{7,}\b/g },
  // GitHub: classic(ghp_/gho_/ghu_/ghs_/ghr_) + fine-grained(github_pat_)
  { id: "github", pattern: /\b(?:gh[porsu]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,})\b/g },
  // Slack bot/user/app/refresh tokens
  { id: "slack", pattern: /\bxox[abprs]-[A-Za-z0-9-]{10,}\b/g },
  // AWS access key id (AKIA/ASIA + 16). 시크릿 키는 접두사가 없어 형태로 잡을 수 없고,
  // 이름 규칙(`aws_secret_access_key`)이 담당한다.
  { id: "aws-key-id", pattern: /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g },
  // Google API key
  { id: "google", pattern: /\bAIza[0-9A-Za-z_-]{30,}\b/g },
  // JWT: 3 base64url segments. `eyJ`로 시작하는 것만 — 임의의 점 3분절을 잡으면
  // 버전 문자열·파일 경로까지 걸린다.
  { id: "jwt", pattern: /\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/g },
  // PEM private key block. 본문 전체를 지운다 — 헤더만 남기면 키가 남는다.
  { id: "pem", pattern: /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g },
];

/**
 * `scheme://user:password@host` 의 자격증명 구간.
 *
 * 사용자 이름까지 지우는 이유: 계정 이름 자체가 개인정보이고, 로그는 지원 번들로
 * 이동할 수 있는 파일이다(§2 D-6).
 */
/*
 * 스킴 길이를 32자로 묶은 것이 이 패턴의 성능 전부다.
 *
 * `[a-zA-Z0-9+.-]*:\/\/` 로 두면 구분자 없는 긴 문자열에서 매 위치마다 끝까지 읽고 한 글자씩
 * 되돌아오므로 O(n²)이 된다 — **실측: 256 KB에 28초.** 실제 URL 스킴은 길어도 `mailto`,
 * `postgres`, `chrome-extension` 정도이므로 상한을 두는 것이 정확성을 잃지 않고 차수를 낮춘다.
 */
const URL_CREDENTIALS = /([a-zA-Z][a-zA-Z0-9+.-]{0,31}:\/\/)[^/\s:@]{1,256}:[^/\s@]{1,256}@/g;

/**
 * 절대 경로를 마지막 두 세그먼트로 줄인다 — 계정명은 지우고 파일은 알아볼 수 있게.
 *
 * 원래 `desktop/src/main/Logger.ts`에만 있었고, 이 파일의 "알려진 한계"가 절대 경로를
 * **그쪽에 위임한다**고 적고 있었다. 그런데 그 함수는 electron-log 싱크에만 걸려 있어서
 * 실행 로그는 지나지 않는다 — 위임 대상이 다른 싱크였다. 실측으로 드러났다(2026-08-15,
 * 46 §17.6 후속): 에이전트가 `.connect-code/desktop-sessions/latest.json`을 읽자 그
 * **파일 내용에 들어 있던** `"workspaceRoot": "C:\\Users\\<계정>\\…"`이 `tool-result`
 * summary로 그대로 기록됐다. `tool-call`/`tool-result`는 `level` 없이 매핑되는 action
 * 등급이라 trace 전용이 아니라 **출고 기본값에서** 남는다.
 *
 * 로그가 스스로 만드는 경로는 워크스페이스 상대라 지금까지 걸리지 않았을 뿐이고, 파일
 * *내용*으로 들어오는 경로는 아무도 보지 않았다. 그래서 규칙을 새로 만들지 않고 이미 도는
 * 구현을 여기로 옮겨 두 싱크가 같은 것을 쓰게 했다.
 *
 * 구분자가 `\\{1,2}`인 것이 옮기면서 바뀐 유일한 부분이고, 그것이 이 결함의 나머지 절반이다.
 * electron-log는 사람이 읽는 메시지를 받으므로 경로에 백슬래시가 하나다. 실행 로그의
 * `summary`는 `safeStringify(event.result)` — **JSON**이라 같은 경로가
 * `C:\\Users\\…`로 들어온다. 단일 백슬래시만 보던 원본 정규식은 그것을 한 건도 잡지 못했다.
 * 즉 함수를 옮기기만 했다면 통과하는 테스트와 새는 로그를 동시에 갖게 됐을 것이다.
 *
 * 중첩 수량자처럼 보이는 `(?:[^…]+\\{1,2})+`가 파국적이지 않은 이유: 안쪽 문자 클래스가
 * `\`와 `:`를 배제하므로 반복 하나가 다음 구분자를 넘어갈 수 없고, 구분자 길이도 유계다.
 * 추론이 아니라 예산 테스트가 경로 모양 입력으로 이것을 잰다.
 *
 * 축약 결과는 백슬래시 하나로 잇는다. 항목이 파일에 쓰일 때 `JSON.stringify`가 다시
 * 이스케이프하므로 JSONL은 그대로 유효하다.
 */
export function shortenAbsolutePaths(text: string): string {
  return text
    .replace(/[A-Za-z]:\\{1,2}(?:[^\\/:*?"<>|\r\n]+\\{1,2})+[^\\/:*?"<>|\r\n]*/g, (match) => shortenSegments(match.split(/\\+/), "\\"))
    .replace(/\/(?:Users|home)\/[^\s"'<>]+/g, (match) => shortenSegments(match.split("/"), "/"));
}

/** 홈 디렉터리를 여는 세그먼트. 이름이 아니라 **위치**로만 홈으로 인정한다. */
const HOME_ROOT_SEGMENT = /^(?:users|home)$/i;

/**
 * 마지막 두 세그먼트만 남기되, 계정명은 깊이와 무관하게 지운다.
 *
 * "마지막 두 개"만으로는 부족하다는 것이 커밋 뒤 커버리지를 재다가 드러났다(2026-08-15).
 * 계정명이 뒤에서 두 번째면 그대로 살아남는다:
 *
 * ```text
 * C:\Users\<계정>\AppData\Local\Temp\ws → …\Temp\ws     계정 없음
 * C:\Users\<계정>\Develop               → …\<계정>\Develop   ← 남는다
 * ```
 *
 * 그리고 실행 로그에 가장 자주 실리는 절대 경로가 workspaceRoot이며, 그것이 정확히 홈 바로
 * 아래인 경우가 흔하다(`C:\Users\me\Projects`). E2E가 통과했던 것은 그 워크스페이스가
 * `AppData\Local\Temp\…`로 깊었기 때문일 뿐이다.
 *
 * 그래서 홈을 여는 세그먼트와 그 **다음 하나**(계정명)를 함께 버린다. 판정은 위치로 한다 —
 * `os.homedir()`에 기대지 않으므로 이 함수가 순수한 채로 남고, 프로젝트 안의 `users/`
 * 디렉터리(선두가 아닌 위치)를 홈으로 오인하지도 않는다.
 *
 * 홈 세그먼트를 남기지 않는 것은 취향이 아니라 **멱등성** 때문이다. `…/Users/Develop`을
 * 돌려주면 그 결과가 다시 `/Users/` 패턴에 걸려 두 번째 통과에서 `Develop`까지 지워진다.
 * `redactLogSecrets`는 요약기와 `record` 양쪽에서 도므로 두 번 지나는 것이 정상 경로다.
 */
function shortenSegments(segments: readonly string[], separator: string): string {
  // 드라이브 문자는 정보가 없고, 남겨 두면 세그먼트 위치 계산이 플랫폼마다 어긋난다.
  const parts = segments.filter(Boolean).filter((part) => !/^[A-Za-z]:$/.test(part));
  // 길이 2 이상일 때만 버린다 — `C:\Users` 자체에는 지울 계정명이 없다.
  if (parts.length >= 2 && HOME_ROOT_SEGMENT.test(parts[0] as string)) parts.splice(0, 2);
  const kept = parts.slice(-2);
  return kept.length === 0 ? "…" : `…${separator}${kept.join(separator)}`;
}

/**
 * 로그에 쓰기 직전의 문자열에서 비밀을 지운다.
 *
 * 순서가 의미를 갖는다: URL 자격증명 → 이름 기반 → 형태 기반. 이름 기반이 먼저 값을
 * `[REDACTED]`로 바꿔 두면 형태 기반이 다시 볼 것이 없고, 반대 순서면 이름은 남은 채
 * 값만 바뀌어 어떤 규칙이 잡았는지 추적이 어려워진다.
 *
 * 절대 경로는 **마지막**이다. 비밀 규칙이 먼저 값을 `[REDACTED]`로 바꾸므로 그 안에 있던
 * 경로는 볼 것이 없어지고, 남은 경로만 축약된다 — 비밀 판정이 경로 축약으로 모양이 바뀐
 * 문자열을 보는 일이 없다.
 *
 * 어떤 입력에도 던지지 않는다. 정규식만 쓰므로 실패 경로가 없지만, 이 함수가 로그 쓰기
 * 경로의 한가운데에 있다는 점에서 계약으로 명시해 둔다.
 */
export function redactSecrets(text: string): string {
  // 로그는 키 본문 덩어리 규칙(저장본 전용, 아래)을 쓰지 않는다 — 로그 출력은 Plan 168 의 바이트 기준(golden)과 같다.
  return shortenAbsolutePaths(redactSecretValuesForLogs(text));
}

/**
 * 키 본문 줄(Plan 170 재검토 1 — 표식 없는 PEM 본문) — base64 글자만으로 된 48자 이상의 한 줄(앞뒤 공백 · `=` 패딩 · CR 허용). 줄 길이 상한
 * 4,096 이라 한 줄 검사는 선형이다.
 */
const KEY_BODY_LINE = /^[ \t]*[A-Za-z0-9+/]{48,4096}={0,2}[ \t]*\r?$/;
/** 키 본문 덩어리 바로 뒤의 짧은 꼬리 줄(PEM 본문의 마지막 줄). */
const KEY_BODY_TAIL_LINE = /^[ \t]*[A-Za-z0-9+/]{1,64}={0,2}[ \t]*\r?$/;
/** 이만큼 연속한 키 본문 줄을 키 본문 덩어리로 본다. */
export const KEY_BODY_MIN_LINES = 4;

export function isKeyBodyLine(line: string): boolean {
  return line.length >= 48 && line.length <= 4_200 && KEY_BODY_LINE.test(line);
}

/** 키 본문 줄 뒤에 같은 덩어리가 이어지는가(본문 줄 또는 짧은 꼬리 줄) — 조각으로 나눠 가릴 때 그 사이에서 자르지 않는다. */
export function keyBodyContinues(previousLine: string, nextLine: string): boolean {
  return isKeyBodyLine(previousLine) && (isKeyBodyLine(nextLine) || (nextLine.length <= 80 && KEY_BODY_TAIL_LINE.test(nextLine)));
}

/**
 * 키 본문 덩어리를 줄마다 `[REDACTED]` 로 — 줄 수 · 줄 끝은 그대로다(파일 원천의 줄 번호가 파일 줄 번호와 같아야 한다). BEGIN/END 표식 없이 본문만
 * 읽힌 구간(큰 파일의 부분 읽기)에서 키가 남던 결함(Plan 170 재검토 1)의 그물이다. 과잉 가림: 48자 이상 base64 글자만인 줄이 넷 이상 이어진
 * 데이터(예: 64자 hex 해시 목록)도 가려진다 — 저장본에 `redacted` 표시가 붙고 원문 복원은 불가로 보인다(손실을 숨기지 않는다).
 */
export function redactKeyBodyRuns(text: string, minLines: number = KEY_BODY_MIN_LINES): string {
  // `minLines` 를 낮추는 것은 검증할 문맥이 없는 부분 읽기(ContextIndexer `redactFileText` 의 `keyBodyMinLines`)뿐이다 — 저장본 기본 규칙은 4줄.
  minLines = Math.max(1, Math.floor(minLines));
  if (text.length < 48 * minLines) return text;
  const lines = text.split("\n");
  let changed = false;
  let runStart = -1;
  const close = (end: number): void => {
    if (runStart >= 0 && end - runStart >= minLines) {
      // PEM 본문의 마지막 줄은 짧다(64자 미만) — 덩어리 바로 뒤의 짧은 base64 줄 하나도 본문의 꼬리로 함께 가린다.
      // 리뷰 L2: 최소 줄 수를 낮춘 경로(검증 불가 부분 읽기)에서는 꼬리 줄도 8자 이상만 — hex 해시 한 줄 다음의 "done" 까지 가리지 않게.
      const next = end < lines.length ? lines[end]! : "";
      const tail = KEY_BODY_TAIL_LINE.test(next) && (minLines >= KEY_BODY_MIN_LINES || next.trim().length >= 8);
      const stop = end < lines.length && tail ? end + 1 : end;
      for (let i = runStart; i < stop; i += 1) lines[i] = lines[i]!.endsWith("\r") ? `${REDACTED}\r` : REDACTED;
      changed = true;
    }
    runStart = -1;
  };
  for (let i = 0; i < lines.length; i += 1) {
    if (isKeyBodyLine(lines[i]!)) {
      if (runStart < 0) runStart = i;
    } else {
      close(i);
    }
  }
  close(lines.length);
  return changed ? lines.join("\n") : text;
}

/** 키 본문으로 보이는 글자 조합 — 대 · 소문자와 숫자가 모두 있다(구분선 "-----" · 낱말 · hex 해시와 구별). */
function keyish(value: string): boolean {
  return /[A-Z]/.test(value) && /[a-z]/.test(value) && /[0-9]/.test(value);
}
/** 따옴표 · 쉼표로 감싼(코드 · JSON 안의) base64 · base64url 본문 줄. */
const WRAPPED_KEY_LINE = /^\s*["'`]?([A-Za-z0-9+/_-]{48,4096})={0,2}["'`]?\s*[,;]?\s*(\r?)$/;
/** 줄 안의 따옴표로 감싼 긴 base64 · base64url 값(JWK `"d": "…"` 따위). */
const QUOTED_KEY_VALUE = /(["'`])([A-Za-z0-9+/_-]{48,})={0,2}\1/g;
/** 앞뒤 줄 없이 홀로 읽힌 짧은 본문 조각 · 꼬리 줄. */
const LONE_KEY_FRAGMENT = /^\s*["'`]?([A-Za-z0-9+/_-]{16,4096})(={0,2})["'`]?\s*[,;]?\s*$/;

/**
 * 리뷰 L1 — 검증할 문맥이 없는 부분 읽기에만(키 본문 한 줄 규칙과 함께): 따옴표 · 쉼표로 감싼 본문 줄, base64url 본문, 줄 안의 따옴표 값, 그리고 구간이
 * 한 줄뿐일 때 그 줄이 16자 이상 본문 조각(PEM 꼬리 줄 · 잘린 본문)이면 가린다. 모두 대 · 소문자 · 숫자가 섞였을 때만(`keyish`) — 구분선 · 낱말은 그대로.
 * 줄 수 · 줄 끝은 보존한다.
 */
export function redactUnverifiedKeyLines(text: string): string {
  const lines = text.split("\n");
  const single = lines.length === 1 || (lines.length === 2 && lines[1] === "");
  let changed = false;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    const wrapped = WRAPPED_KEY_LINE.exec(line);
    if (wrapped && keyish(wrapped[1]!)) {
      lines[i] = `${REDACTED}${wrapped[2]}`;
      changed = true;
      continue;
    }
    const replaced = line.replace(QUOTED_KEY_VALUE, (whole, quote: string, body: string) => (keyish(body) ? `${quote}${REDACTED}${quote}` : whole));
    if (replaced !== line) {
      lines[i] = replaced;
      changed = true;
      continue;
    }
    if (single) {
      const lone = LONE_KEY_FRAGMENT.exec(line.replace(/\r$/, ""));
      if (lone && (keyish(lone[1]!) || (lone[2]!.length > 0 && /[0-9]/.test(lone[1]!)))) {
        lines[i] = line.endsWith("\r") ? `${REDACTED}\r` : REDACTED;
        changed = true;
      }
    }
  }
  return changed ? lines.join("\n") : text;
}

/**
 * 검증할 문맥이 없는 부분 읽기의 저장본 규칙 전부(키 본문 한 줄 규칙 + 위 확장 규칙) — 색인기의 새 청크와 스키마 v7 의 기존 청크 제자리 가림이 같은
 * 함수를 쓴다(리뷰 R3). 줄 단위라 청크 경계와 무관하다. 줄 수 · 줄 끝 보존.
 */
export function redactUnverifiedKeyText(text: string): string {
  return redactUnverifiedKeyLines(redactKeyBodyRuns(text, 1));
}

/**
 * 비밀 **값**만 지운다 — 절대 경로는 줄이지 않는다 (Plan 168 §8.1.1, Plan 166 §7 규칙 9).
 *
 * 컨텍스트 저장소의 저장본(원장 · 아티팩트 · 청크 · 압축 블록 · 재개 스냅샷 · 사이드카 응답)이 쓴다. `redactSecrets` 를 쓰면
 * 컴파일 · 테스트 출력의 `D:\proj\src\a.ts(10,5)` 같은 경로가 전부 줄어 증거와 정확 복원이 깨진다. 규칙(URL 자격증명 → 이름 기반
 * → YAML 본문 → 형태 기반)과 순서는 로그 경로와 공유한다. secret-values/3은 공백 포함 따옴표 값과 YAML 본문 가림을
 * 강화했다. secret-values/4는 scheme의 바깥 name:value 매치보다 URL query/fragment 값을 먼저 가리고 인용 구조를 보존한다.
 * 저장본에서 절대 경로를 줄이지 않는 계약은 유지하며 redactor는 이 모듈 하나다.
 */
export function redactSecretValues(text: string): string {
  // 저장본 전용 규칙(secret-values/2): 표식 없는 키 본문 덩어리. 줄 단위라 다른 규칙과 겹치지 않는다(PEM 블록은 형태 규칙이 먼저 통째로 지운다).
  return redactKeyBodyRuns(redactSecretValuesForLogs(text));
}

/** Shared YAML scalar/indented-body state, used before both scalar and streamed redaction. */
export class YamlSecretState {
  private indent: number | undefined;
  private pendingWeak: number | undefined;
  get active(): boolean { return this.indent !== undefined || this.pendingWeak !== undefined; }
  inspect(line: string): { kind: "header"; prefix: string } | { kind: "body" } | undefined {
    if (this.pendingWeak !== undefined) {
      if (!line.trim()) return undefined;
      const indent = this.pendingWeak; this.pendingWeak = undefined;
      if ((/^[ \t]*/.exec(line)?.[0].length ?? 0) > indent && !/^-?\d+(?:\.\d+)?(?:[\s,}\]]|$)/.test(line.trim())) this.indent = indent;
    }
    if (this.indent !== undefined) {
      if (!line.trim()) return undefined;
      if ((/^[ \t]*/.exec(line)?.[0].length ?? 0) > this.indent) return { kind: "body" };
      this.indent = undefined;
    }
    if (!line.includes(":")) return undefined;
    const match = /^([ \t]*)(["']?)([A-Za-z0-9_.-]{1,120})\2([ \t]*:[ \t]*)([^\n]*)$/.exec(line);
    if (!match) return undefined;
    const grade = classifyName(match[3]);
    const value = match[5].trim();
    if (match[2] && /^\[REDACTED\][ \t]*[,}\]]+[ \t]*$/.test(value)) return undefined;
    // JSON literals keep their comma/closing structure; the scalar rules redact only their value.
    if (match[2] && /^(?:null|true|false|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)[ \t]*[,}\]]*$/.test(value)) return undefined;
    if (grade === "weak" && !value) { this.pendingWeak = match[1].length; return undefined; }
    if (/^["']/.test(value) || grade === "none" || (grade === "weak" && /^-?\d+(?:\.\d+)?(?:[\s,}\]]|$)/.test(value))) return undefined;
    this.indent = match[1].length;
    return { kind: "header", prefix: match[1] + match[2] + match[3] + match[2] + match[4] };
  }
}

function redactYamlSecretFields(text: string, state = new YamlSecretState()): string {
  let at = 0, last = 0;
  const parts: string[] = [];
  while (at < text.length) {
    const newline = text.indexOf("\n", at);
    const end = newline < 0 ? text.length : newline;
    const line = text.slice(at, end);
    const decision = state.inspect(line);
    if (decision) {
      parts.push(text.slice(last, at), decision.kind === "header" ? decision.prefix + REDACTED : REDACTED, line.endsWith("\r") ? "\r" : "");
      last = end;
    }
    at = end + 1;
  }
  if (!parts.length) return text;
  parts.push(text.slice(last));
  return parts.join("");
}

/** 로그·저장본 공통 규칙: URL 자격증명 → 이름 기반 → YAML 본문 → 형태 기반. */
function redactSecretValuesForLogs(text: string): string {
  let out = text.replace(URL_CREDENTIALS, `$1${REDACTED}:${REDACTED}@`);
  for (const rule of NAME_RULES) {
    // 콜백 형태를 쓰는 이유는 §이름 판정 주석 참조: 등급·값 형태 판정이 정규식으로는
    // 중첩 수량자를 요구하고, 그것이 실측 17초의 원인이었다.
    out = out.replace(rule.pattern, (...args: unknown[]) => rule.apply(args.slice(0, -2) as unknown as RegExpMatchArray));
  }
  out = redactYamlSecretFields(out);
  for (const rule of SHAPE_RULES) out = out.replace(rule.pattern, REDACTED);
  return out;
}

/** `redactSecretValues` 규칙의 판 — 원장 `messages.redaction_rules` 에 적는다(규칙이 바뀌면 재검토 대상 판별). */
export const SECRET_VALUE_RULES_VERSION = "secret-values/4";

/** 규칙 식별자 목록 — 테스트가 "규칙 하나를 되돌리면 한 건만 실패"를 확인할 때 쓴다. */
export const REDACTION_RULE_IDS: readonly string[] = [
  "url-credentials",
  ...NAME_RULES.map((rule) => rule.id),
  "yaml-secret-fields",
  ...SHAPE_RULES.map((rule) => rule.id),
  "absolute-path",
];

/**
 * 이 함수가 선형 시간이어야 하는 이유를 상수로 고정한다.
 *
 * 모든 로그 쓰기가 여기를 지나므로, 큰 도구 결과 하나가 event loop를 멈추면 로그가 기능을
 * 망가뜨린다. 테스트가 이 예산으로 회귀를 막는다 (실측: 중첩 수량자 구현은 200 KB에 17초,
 * 현재 구현은 같은 입력에서 밀리초 단위).
 */
export const REDACTION_BUDGET_MS_PER_256KB = 250;

/**
 * 알려진 한계 — 마스킹되지 **않는** 것.
 *
 * 목록으로 남기는 이유: 커버리지 16/16이라는 수치가 "전부 잡는다"로 읽히면 안 된다.
 * 1차 방어는 값을 로그에 넣지 않는 것이고(GUI_Plan 46 §2 D-6), 이 모듈은 그물이다.
 *
 * - 숫자만으로 된 비밀 (`{"token":123456789}`) — 사용량 카운터와 구분할 수 없다.
 * - 접두사 없는 고엔트로피 문자열 — 해시·UUID·base64 데이터와 구분할 수 없다.
 * - 이름 없이 자유 텍스트에 놓인 사용자 정의 형식의 토큰.
 * - 개인정보(이름·이메일·주소) — 이 모듈의 범위가 아니다.
 *
 * 절대 경로는 2026-08-15까지 이 목록에 있었고, "electron-log 쪽 `shortenAbsolutePaths`가
 * 별도로 처리한다"고 적혀 있었다. 그 위임은 **싱크 경계를 넘지 못했다** — 그 함수는
 * electron-log에만 걸려 있고 실행 로그는 지나지 않았다. 지금은 `redactSecrets`가 직접
 * 호출하므로 한계가 아니라 규칙이다.
 */
export const REDACTION_KNOWN_GAPS: readonly string[] = [
  "numeric-only secret under an ambiguous name",
  "prefix-less high-entropy string",
  "custom token format in free text",
  "personal data (out of scope)",
];

/** 이보다 큰 글은 조각마다 가리고 양보한다. */
const REDACTION_PIECE_CHARS = 256 * 1024;

/**
 * `redactSecretValues` 를 줄 경계 조각마다(리뷰 M-7) — 결과는 한 번에 부른 것과 같아야 한다. 그래서 조각 경계는 ① 줄 끝이고 ② PEM 블록
 * 안이 아니며(`-----BEGIN … PRIVATE KEY-----` 뒤 END 전이면 END 줄 뒤로 미룬다) ③ 앞 줄이 `:` · `=` 로 끝나지 않는(이름 규칙의 값이 다음 줄에
 * 있을 수 있다) 곳이다. 작은 글은 한 번에.
 */
export async function redactSecretValuesYielding(text: string): Promise<string> {
  if (text.length <= REDACTION_PIECE_CHARS) return redactSecretValues(text);
  const parts: string[] = [];
  const yamlState = new YamlSecretState();
  let from = 0;
  while (from < text.length) {
    let cut = Math.min(text.length, from + REDACTION_PIECE_CHARS);
    if (cut < text.length) {
      let newline = text.indexOf("\n", cut);
      // ③ — 값이 다음 줄에 이어질 수 있는 줄 끝은 피한다(몇 줄 더 간다).
      for (let guard = 0; newline >= 0 && guard < 64 && /[:=]\s*$/.test(text.slice(Math.max(from, newline - 64), newline)); guard += 1) newline = text.indexOf("\n", newline + 1);
      cut = newline < 0 ? text.length : newline + 1;
      // ④(Plan 170 재검토 1) — 키 본문 덩어리(base64 글자만인 긴 줄들) 한가운데서 자르지 않는다(나뉘면 두 쪽이 각자 줄 수 미달로 남는다).
      for (let guard = 0; cut < text.length && guard < 1_024; guard += 1) {
        const prevStart = text.lastIndexOf("\n", cut - 2) + 1;
        const nextEnd = text.indexOf("\n", cut);
        const nextLine = text.slice(cut, nextEnd < 0 ? text.length : nextEnd);
        if (!keyBodyContinues(text.slice(prevStart, cut - 1), nextLine)) break;
        cut = nextEnd < 0 ? text.length : nextEnd + 1;
      }
      // ② — PEM 블록 안이면 END 뒤까지.
      const begin = text.lastIndexOf("-----BEGIN ", cut);
      if (begin >= from && text.lastIndexOf("-----END ", cut) < begin) {
        const end = text.indexOf("-----END ", cut);
        const endLine = end < 0 ? -1 : text.indexOf("\n", end);
        cut = end < 0 || endLine < 0 ? text.length : endLine + 1;
      }
    }
    parts.push(redactSecretValues(redactYamlSecretFields(text.slice(from, cut), yamlState)));
    from = cut;
    if (from < text.length) await new Promise<void>((resolve) => setImmediate(resolve));
  }
  return parts.join("");
}
