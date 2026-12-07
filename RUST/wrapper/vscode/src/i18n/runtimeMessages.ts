import type { LanguageSetting, OutputLanguageSetting } from "../config/schema.js";

/**
 * Runtime status/recovery/error messages are emitted as interpolated English strings from many sites
 * (ConversationRuntime loop, stall watch, loop detectors, recovery). Rather than thread i18n through
 * every emit site (high churn, risk to the hardened loop logic), this module localizes them at the
 * single render boundary in each host (CLI ttyRenderer, VSIX forwardRuntimeEvent). Each rule is an
 * anchored regex over the exact English template with capture groups for the dynamic parts; only the
 * covered templates are translated and anything unmatched falls through to English (graceful).
 */
const RULES: Array<{ re: RegExp; ko: string | ((substring: string, ...groups: string[]) => string) }> = [
  { re: /^runtime started$/, ko: "런타임 시작됨" },
  /*
   * provider 계층이 **네트워크 이전에** 던지는 설정 오류 (12회차 R12-4).
   *
   * 이 모듈은 원래 런타임이 emit하는 상태·복구 문구만 다뤘고, provider가 `throw new Error(…)`로
   * 던진 문자열은 규칙 목록에 없었다. 그 문자열이 데스크톱의 "원인:" 줄로 그대로 흘러가
   * 한국어 화면 한복판에 영어 두 문장이 남았다(실측 2026-08-24).
   *
   * 여기 넣은 것은 **우리가 쓴 문장**만이다. HTTP 오류(`… failed: 401 …`)는 서버 자신의
   * 말을 싣고 있으므로 번역하지 않는다 — 그것은 증거이고, 증거를 옮겨 적으면 지어내는 것이
   * 된다. 그 경우의 "무엇을 해야 하나"는 `describeRunStop`의 한국어 카드가 답한다(R12-1).
   */
  { re: /^OpenAI-compatible request requires a model\. Select one with \/v1\/models or set the profile's model before starting a run\.$/,
    ko: "OpenAI-compatible 요청에는 모델이 필요합니다. /v1/models에서 고르거나, 실행 전에 프로필의 모델을 지정하세요." },
  { re: /^Anthropic request requires a model\. Set the profile's model or pass model in the request\.$/,
    ko: "Anthropic 요청에는 모델이 필요합니다. 프로필의 모델을 지정하거나 요청에 model을 실어 보내세요." },
  { re: /^Unsupported provider engine: ([\s\S]+)$/, ko: "지원하지 않는 provider 엔진입니다: $1" },
  /*
   * 스트림이 끊기거나 멈춘 경우 — Plan 147 (QA 보고서 v45 BUG-013).
   *
   * 이 넷은 **우리가 쓴 문장**이다(`OpenAICompatProvider`·`AnthropicProvider` 가 던진다).
   * 바로 위 머리말의 경계가 그대로 적용된다 — 서버가 실은 말(`… failed: 500 …`)은 증거라
   * 그대로 두고, 우리가 쓴 진단 문구는 사용자 언어로 옮긴다.
   *
   * 실측(QA v45): 한국어 실행에서 이 문장들이 영어로 남아, 상태 줄은 한국어인데 정작
   * **무엇이 잘못됐는지 말하는 줄만 외국어**였다. `[DONE] marker`·`prefill` 같은 낱말은
   * 사용자가 판단에 쓸 수 있는 정보가 아니므로, 옮기면서 **무슨 일이 일어났는지**로 바꾼다.
   *
   * 유휴 시간의 숫자는 보존한다 — 그 값이 "120초에 중단한다" 는 약속을 지켰다는 증거다.
   */
  { re: /^OpenAI-compatible stream: provider closed connection before \[DONE\] marker \(backend may have aborted request during prefill\)$/,
    ko: "모델 서버가 응답을 끝맺기 전에 연결을 끊었습니다. 서버가 요청을 중단했을 수 있습니다." },
  { re: /^Anthropic stream ended without a terminal marker \(message_stop\/stop_reason\) — connection likely dropped mid-response; treating as an incomplete provider error\.$/,
    ko: "모델 서버가 응답을 끝맺기 전에 연결을 끊었습니다. 받다 만 응답이므로 실패로 처리합니다." },
  { re: /^(OpenAI-compatible|Anthropic) stream idle timed out after (\d+)ms$/,
    ko: "$1 응답이 $2ms 동안 오지 않아 중단했습니다." },
  { re: /^(OpenAI-compatible|Anthropic) stream aborted$/, ko: "$1 응답 수신이 중단됐습니다." },
  /*
   * `doctor` 의 값 쪽 문장 — Plan 147 (QA 보고서 v45 BUG-009).
   *
   * 한국어 우선 제품에서 **첫 진단 명령이 통째로 영어**였다. 여기 넣는 것은 `doctor` 가
   * 직접 쓰는 문장뿐이다 — 연동 모듈들(calendar·telegram·otel …)의 상세 문장은 아직
   * 영어이고, 그쪽은 대부분 `disabled` 로 접혀 화면에 나오지 않는다.
   *
   * 규칙표는 **아는 문장만** 옮기고 나머지는 영어로 흘려보내므로, 규칙을 더할수록 화면이
   * 점점 한국어가 된다. 8개 모듈을 한 번에 고치지 않아도 되는 것이 이 구조의 이점이다.
   *
   * 키(`doctor:`·`provider:`)는 값이 아니라 식별자라 여기 오지 않는다 —
   * `localizeDoctorLine` 이 값만 떼어 넘긴다.
   */
  { re: /^attention - the active provider did not answer$/, ko: "주의 - 활성 provider 가 응답하지 않았습니다" },
  { re: /^attention - the configured model "([\s\S]+)" is not served by this endpoint$/,
    ko: "주의 - 설정된 모델 \"$1\" 을(를) 이 endpoint 가 제공하지 않습니다" },
  { re: /^unreachable - ([\s\S]+)$/, ko: "연결 실패 - $1" },
  { re: /^unknown - not probed \(([\s\S]+)\)$/, ko: "확인 못함 - 확인을 시도하지 않았습니다 ($1)" },
  { re: /^reachable \((\d+) models?\)$/, ko: "연결됨 (모델 $1개)" },
  { re: /^"([\s\S]+)" is not in this endpoint's list \(served: ([\s\S]+)\)$/,
    ko: "\"$1\" 이(가) 이 endpoint 의 목록에 없습니다 (제공 중: $2)" },
  { re: /^(\d+) loaded from (\d+) paths?$/, ko: "$2개 경로에서 $1개를 읽었습니다" },
  { re: /^not a git repository$/, ko: "git 저장소가 아닙니다" },
  { re: /^no files detected$/, ko: "발견된 파일이 없습니다" },
  // `doctor` 의 서버 계측 줄 (Plan 167 F-05). 출처(`props`·`health`·`models`)와 능력 이름은 식별자라 옮기지 않는다.
  { re: /^window (\d+) tokens \(server (props|health|models)\), token counter: ([\w-]+)$/, ko: "창 $1 토큰 (서버 $2), 토큰 계수: $3" },
  { re: /^unknown - the server reported no context window \(token counter: ([\w-]+)\)$/, ko: "모름 - 서버가 컨텍스트 창을 알려 주지 않았습니다 (토큰 계수: $1)" },
  { re: /^not applicable - only OpenAI-compatible servers are probed$/, ko: "해당 없음 - OpenAI 호환 서버만 확인합니다" },
  /*
   * 답한 모델이 요청한 모델과 다르다 (73회차 R73-A).
   *
   * 이 줄은 "무엇이 이 답을 만들었는가"를 말한다. 모델 이름 두 개는 **증거**이므로 옮기지
   * 않고 그대로 싣는다 — R12-4에서 HTTP 오류 본문을 남긴 것과 같은 판단이다.
   */
  { re: /^Model mismatch: requested "([^"]+)" but the server answered as "([^"]+)"\.$/,
    ko: "모델 불일치: \"$1\" 을(를) 요청했지만 서버는 \"$2\" 로 답했습니다." },
  // Plan 167 F-11: 비표준 서버가 tool_calls 조각마다 다른 id·이름을 보냈다. 값은 싣지 않는 고정 문장이다.
  { re: /^Tool call fragment changed its id or name mid-stream; keeping the first value\.$/,
    ko: "도구 호출 조각의 id 또는 이름이 응답 도중 바뀌었습니다. 처음 받은 값을 유지합니다." },
  /*
   * 권한 정책이 내는 **승인 사유** (13회차 R13-8).
   *
   * 이 문장들은 사용자가 [허용]/[거부]를 누르기 **직전에** 읽는 것이라, 다른 자리의 영어보다
   * 비싸다. 실측: 한국어 화면의 권한 카드 한복판에 "Workspace write requires approval."
   *
   * `ask` 갈래의 고정 문장만 넣는다. `[careful:lane] …` 처럼 분류기 출력이 박힌 것과
   * bash 명령 분석 결과는 **증거**이므로 옮기지 않는다 — R12-4에서 HTTP 오류 본문을 남긴
   * 것과 같은 판단이다.
   */
  { re: /^Workspace write requires approval\.$/, ko: "작업공간에 파일을 쓰려면 승인이 필요합니다." },
  /*
   * 계획만 모드의 쓰기 승인 (61회차 R61-A).
   *
   * 위 문장과 **같은 상황이 아니다** — 사용자가 [계획만] 을 골라 둔 채로 파일이
   * 바뀌려는 순간이다. 동작은 그대로 둔다(승인은 사용자의 결정이다). 다만 그 사실을
   * 승인창이 말하지 않으면, 앞 문장과 구별되지 않아 습관적으로 눌리게 된다.
   */
  { re: /^Workspace write requires approval\. Plan-only mode does not block writes: approving changes the file\.$/,
    ko: "작업공간에 파일을 쓰려면 승인이 필요합니다. [계획만] 모드는 쓰기를 막지 않습니다 — 승인하면 파일이 실제로 바뀝니다." },
  /*
   * 86회차 — 계획만 모드의 두 갈래.
   *
   * 위 문장은 계획 경로를 모르는 설치에만 남는 물러섬이고, 아래 둘이 이제 기본이다.
   * 경로가 문장 안에 들어가므로 앞뒤를 나눠 잡는다 — 경로까지 정규식에 박으면 설정을
   * 바꾼 사용자에게만 영어가 남는다.
   */
  { re: /^PLAN mode: approving writes the plan to (.+)\. Source files are not changed in this mode\.$/,
    ko: "[계획만] 모드입니다. 승인하면 계획을 $1 에 적습니다. 소스 파일은 이 모드에서 바뀌지 않습니다." },
  { re: /^PLAN mode does not change files\. Write what you would change to (.+) instead, then switch modes to apply it\.$/,
    ko: "[계획만] 모드는 파일을 바꾸지 않습니다. 무엇을 어떻게 바꿀지 $1 에 적고, 실제로 적용할 때 모드를 바꾸세요." },
  // 35차 BUG-023 · 046 — [계획만] 잠금과, 승인 카드에 영어로 남던 AUTO · 셸 분류 사유.
  { re: /^PLAN mode does not change files, so (\S+) is blocked\. Switch to another mode to run it\.$/,
    ko: "[계획만] 모드는 파일을 바꾸지 않으므로 $1 도구를 막았습니다. 실행하려면 모드를 바꾸세요." },
  { re: /^AUTO mode: destructive or critical (\S+) action requires confirmation\.$/,
    ko: "AUTO 모드지만 파괴적이거나 위험한 동작이라 확인이 필요합니다." },
  { re: /^AUTO mode: write outside workspace requires confirmation \(([\s\S]+)\)\.$/,
    ko: "AUTO 모드지만 작업 폴더 밖에 쓰는 동작이라 확인이 필요합니다 ($1)." },
  { re: /^(\[\S+\] )?Command may write files inside the workspace\.$/, ko: "$1작업 폴더의 파일을 바꿀 수 있는 명령입니다." },
  { re: /^(\[\S+\] )?Command may access the network\.$/, ko: "$1네트워크에 접속할 수 있는 명령입니다." },
  { re: /^(\[\S+\] )?Command may start a server, watcher, or long-running process\.$/, ko: "$1서버 · 감시기처럼 오래 도는 프로세스를 시작할 수 있는 명령입니다." },
  { re: /^(\[\S+\] )?Command is a test or build command\.$/, ko: "$1시험 또는 빌드 명령입니다." },
  { re: /^(\[\S+\] )?Command appears read-only\.$/, ko: "$1읽기만 하는 것으로 보이는 명령입니다." },
  { re: /^(\[\S+\] )?Command requires explicit review\.$/, ko: "$1내용을 직접 확인해야 하는 명령입니다." },
  { re: /^Network access requires approval\.$/, ko: "네트워크 접근에는 승인이 필요합니다." },
  { re: /^Interactive action requires user input\.$/, ko: "이 동작은 사용자 입력이 필요합니다." },
  { re: /^Critical action requires confirmation even in dangerFullAccess\.$/,
    ko: "위험한 동작이라 dangerFullAccess에서도 확인이 필요합니다." },
  { re: /^readOnly mode requires confirmation for execute-light probes\.$/,
    ko: "readOnly 모드에서는 가벼운 실행 점검에도 확인이 필요합니다." },
  { re: /^readOnly mode blocks mutating, network, and shell actions\.$/,
    ko: "readOnly 모드는 변경·네트워크·셸 동작을 막습니다." },
  { re: /^Freeze scope is active; write tools require an explicit target path\.$/,
    ko: "동결 범위가 켜져 있어, 쓰기 도구는 대상 경로를 명시해야 합니다." },
  { re: /^Freeze scope is active but workspace root is unavailable\.$/,
    ko: "동결 범위가 켜져 있는데 작업공간 루트를 알 수 없습니다." },
  // 운영 모드 승격(PLAN/EDIT/MULTI-EDIT). 모드 이름과 도구 종류가 값으로 들어온다.
  { re: /^(PLAN|EDIT|MULTI-EDIT|RUN) mode requires approval for (write|execute|network) tools \(dangerFullAccess overridden\)\.$/,
    ko: "$1 모드에서는 $2 도구에 승인이 필요합니다 (dangerFullAccess보다 우선)." },
  // 옛 형식. 이미 기록된 실행 로그(`LOG/exec-*.jsonl`)를 다시 읽을 때 쓰이므로 남긴다 — 새
  // 실행은 아래의 분모 없는 형식을 낸다 (10회차 R10-5).
  { re: /^iteration (\d+)\/(\d+): preparing$/, ko: "반복 $1/$2: 준비 중" },
  { re: /^iteration (\d+): preparing$/, ko: "반복 $1: 준비 중" },
  { re: /^iteration (\d+): sending request to backend : ([\s\S]*)$/, ko: "반복 $1: 백엔드에 요청 전송 : $2" },
  { re: /^iteration (\d+): retrying request to backend \(attempt (\d+)\) : ([\s\S]*)$/, ko: "반복 $1: 백엔드 요청 재시도 (시도 $2) : $3" },
  { re: /^receiving response from backend$/, ko: "백엔드 응답 수신 중" },
  { re: /^tokens: prompt=(\d+), output=(\d+)$/, ko: "토큰: 프롬프트=$1, 출력=$2" },
  { re: /^steering injected: ([\s\S]*)$/, ko: "스티어링 주입됨: $1" },
  { re: /^tool loop recovery injected for ([\s\S]+) \(attempt (\d+)\)$/, ko: "도구 루프 복구 주입됨: $1 (시도 $2)" },
  { re: /^tool ([\s\S]+) running for (\d+)s$/, ko: "도구 $1 $2초 실행 중" },
  // 정지 감시·유휴·첫 토큰 같은 낱말은 우리 코드의 용어다 — 사용자가 알아야 하는 것은 "모델 서버가 조용하다,
  // 얼마 뒤 자동으로 멈춘다" 둘뿐이다 (2026-09-30 종합 QA, BUG-012). 숫자(초)는 그대로 둔다.
  /*
   * QA1029 T2(CLI-BUG-013 · VSCODE-BUG-005): 엔진이 남은 재전송 수(`resends left N`)를 싣는다. 종전 "N초가 지나면 자동으로 중단합니다" 는
   * 사실이 아니었다 — 중단 뒤 같은 요청을 2번 더 보냈다. 남은 수가 0일 때만 "중단" 이라고 말한다. 아래 옛 형식은 기록된 로그용으로 남긴다.
   */
  { re: /^backend idle (\d+)s — aborting stream \(idle timeout (\d+)s; resends left 0\)$/, ko: "모델 서버가 $1초 동안 응답하지 않아 중단했습니다 (제한 $2초)." },
  { re: /^backend idle (\d+)s — aborting stream \(first-token timeout (\d+)s; resends left 0\)$/, ko: "모델 서버가 $1초 동안 첫 응답을 보내지 않아 중단했습니다 (제한 $2초)." },
  { re: /^backend idle (\d+)s — aborting stream \(idle timeout (\d+)s; resends left (\d+)\)$/, ko: "모델 서버가 $1초 동안 응답하지 않아 요청을 끊고 다시 보냅니다 (제한 $2초, 남은 재전송 $3회)." },
  { re: /^backend idle (\d+)s — aborting stream \(first-token timeout (\d+)s; resends left (\d+)\)$/, ko: "모델 서버가 $1초 동안 첫 응답을 보내지 않아 요청을 끊고 다시 보냅니다 (제한 $2초, 남은 재전송 $3회)." },
  { re: /^backend silent for (\d+)s \(stall watch; idle abort at (\d+)s; resends left 0\)$/, ko: "모델 서버가 $1초째 아무것도 보내지 않습니다. $2초가 되면 중단합니다." },
  { re: /^backend silent for (\d+)s \(stall watch; first-token abort at (\d+)s; resends left 0\)$/, ko: "모델 서버가 $1초째 첫 응답을 보내지 않습니다. $2초가 되면 중단합니다." },
  { re: /^backend silent for (\d+)s \(stall watch; idle abort at (\d+)s; resends left (\d+)\)$/, ko: "모델 서버가 $1초째 아무것도 보내지 않습니다. $2초가 되면 요청을 끊고 다시 보냅니다 (남은 재전송 $3회)." },
  { re: /^backend silent for (\d+)s \(stall watch; first-token abort at (\d+)s; resends left (\d+)\)$/, ko: "모델 서버가 $1초째 첫 응답을 보내지 않습니다. $2초가 되면 요청을 끊고 다시 보냅니다 (남은 재전송 $3회)." },
  // QA1029 T2: 재시도 대기 한 줄(`stall` 키 — 제자리 갱신). 무엇 때문에 · 몇 번째 · 얼마 뒤를 말한다. 분모는 실패 종류별 실제 상한이다.
  { re: /^provider server not reachable — retry (\d+)\/(\d+) in (\d+)s$/, ko: "모델 서버에 연결하지 못했습니다. $3초 뒤 다시 시도합니다 ($1/$2)." },
  { re: /^provider HTTP (\d+) — retry (\d+)\/(\d+) in (\d+)s$/, ko: "모델 서버가 HTTP $1 오류를 돌려줬습니다. $4초 뒤 다시 시도합니다 ($2/$3)." },
  { re: /^provider timeout — retry (\d+)\/(\d+) in (\d+)s$/, ko: "모델 서버 응답 시간이 제한을 넘었습니다. $3초 뒤 다시 시도합니다 ($1/$2)." },
  { re: /^provider rate_limit — retry (\d+)\/(\d+) in (\d+)s$/, ko: "모델 서버가 요청 빈도를 제한했습니다. $3초 뒤 다시 시도합니다 ($1/$2)." },
  { re: /^provider ([a-z_]+) — retry (\d+)\/(\d+) in (\d+)s$/, ko: "모델 서버 요청이 실패했습니다 ($1). $4초 뒤 다시 시도합니다 ($2/$3)." },
  { re: /^backend idle (\d+)s — aborting stream \(idle timeout (\d+)s\)$/, ko: "모델 서버가 $1초 동안 응답하지 않아 중단했습니다 (제한 $2초)." },
  { re: /^backend idle (\d+)s — aborting stream \(first-token timeout (\d+)s\)$/, ko: "모델 서버가 $1초 동안 첫 응답을 보내지 않아 중단했습니다 (제한 $2초)." },
  { re: /^backend silent for (\d+)s \(stall watch; idle abort at (\d+)s\)$/, ko: "모델 서버가 $1초째 아무것도 보내지 않습니다. $2초가 지나면 자동으로 중단합니다." },
  { re: /^backend silent for (\d+)s \(stall watch; first-token abort at (\d+)s\)$/, ko: "모델 서버가 $1초째 첫 응답을 보내지 않습니다. $2초가 지나면 자동으로 중단합니다." },
  /*
   * 숨은 출력의 **종류**도 옮긴다 (14회차 R14-5).
   *
   * 아래 일반 규칙은 `$1`을 원문 그대로 실어서, 한국어 화면에 `백엔드 출력 수신 중:
   * buffered text (…)`가 떴다. 그 낱말은 서버가 보낸 것이 아니라 우리 코드의 리터럴이고
   * (`OpenAICompatProvider`·`AnthropicProvider`의 `hiddenActivityDetail`), 그래서
   * R13-8이 세운 기준으로는 **우리가 쓴 문장** 쪽이다 — 증거가 아니라 옮길 말이다.
   *
   * 구체 규칙이 일반 규칙보다 **앞에** 있어야 한다. `localizeRuntimeMessage`는 먼저
   * 맞는 규칙에서 멈춘다. 아래 일반 규칙은 provider가 새 종류를 내놓았을 때의 그물로
   * 남긴다 — 그 경우 종류만 영어로 남고 문장은 한국어다.
   */
  { re: /^backend streaming tool call arguments for (\d+)s$/, ko: "백엔드 출력 수신 중: 도구 호출 인자 ($1초 경과)" },
  { re: /^backend streaming buffered text for (\d+)s$/, ko: "백엔드 출력 수신 중: 모아 둔 글 ($1초 경과)" },
  { re: /^backend streaming hidden output for (\d+)s$/, ko: "백엔드 출력 수신 중: 숨은 출력 ($1초 경과)" },
  { re: /^backend streaming ([\s\S]+) for (\d+)s$/, ko: "백엔드 출력 수신 중: $1 ($2초 경과)" },
  /*
   * 하위 에이전트의 진행 (75회차 A).
   *
   * 틀만 옮긴다. 뒤에 붙는 요약(`running · heartbeat 3s ago · activity 12s ago · elapsed 2m`)은
   * 상태 이름과 경과로 이루어진 **증거**이므로 위 `backend streaming` 이 숫자를 그대로 싣는
   * 것과 같은 이유로 옮겨 적지 않는다.
   */
  { re: /^sub-agent progress: ([\s\S]+)$/, ko: "하위 에이전트 진행: $1" },
  // 조용하지 않은데 오래 걸리는 응답 (사용자 결정 C). 위 줄의 "보이는 텍스트" 짝이다.
  { re: /^backend responding for (\d+)s \(attempt limit (\d+)s\)$/, ko: "백엔드 응답 수신 중 — $1초 경과 (시도 상한 $2초)" },
  { re: /^context auto-compacted mid-run$/, ko: "실행 중 컨텍스트 자동 압축됨" },
  /*
   * 송신 전 예산 게이트 (Plan 167 F-01 · F-03). 숫자(창 · 토큰)는 증거라 그대로 싣는다. 차단 문장의 괄호 안 `key=value` 는 호스트가
   * 다시 읽는 계약(`parseBudgetExceeded`)이라 옮기지 않는다 — 앞머리 문장만 옮긴다.
   */
  { re: /^context auto-compacted before sending$/, ko: "보내기 전에 컨텍스트를 자동 압축했습니다(송신 전 예산)" },
  { re: /^output cap reduced to (\d+) tokens — window (\d+), prompt ~(\d+)$/, ko: "응답 한도를 $1 토큰으로 줄였습니다 — 창 $2, 입력 약 $3" },
  { re: /^pre-send budget: left out (retrieval|memory) context "([^"]+)" so the request fits the (\d+)-token window$/,
    ko: "송신 전 예산: 요청이 창($3 토큰)에 들어가도록 선택적으로 붙인 $1 항목 \"$2\" 를 이번 요청에서 뺐습니다" },
  { re: /^pre-send budget check \(warn\): even the lower-bound size ~(\d+) tokens plus (\d+) answer tokens exceeds the (\d+)-token window — sending anyway with max_tokens (\d+) \(contextWindow\.preSendGate=warn\)$/,
    ko: "송신 전 예산 점검(warn): 하한 크기 약 $1 토큰에 답 공간 $2 를 더하면 창($3 토큰)을 넘지만 설정에 따라 max_tokens $4 로 그대로 보냅니다 (contextWindow.preSendGate=warn)" },
  { re: /^CONTEXT_BUDGET_EXCEEDED: the request does not fit the model's token window even at its lower-bound size, so it was not sent (\([^)]*\))$/,
    ko: "CONTEXT_BUDGET_EXCEEDED: 요청이 하한 크기로도 모델의 토큰 창에 들어가지 않아 보내지 않았습니다 $1" },
  /*
   * 압축이 **무엇을 얼마나** 버렸는가 (81회차).
   *
   * 위 한 줄은 압축이 일어났다는 사실만 말하고, 규모는 이 두 문장이 말한다. 셋 다 데스크톱에
   * 닿지 않고 있었고(키 없는 status), 닿는 CLI·확장에서는 영어로 남아 있었다.
   *
   * 전략 이름과 토큰 수는 **증거**이므로 옮기지 않는다 — HTTP 오류 본문을 남긴 것과 같은
   * 판단이다. `blocked` 쪽은 압축이 도움이 되지 못했다는 뜻이라 요청 자체가 실패할 수 있고,
   * 그래서 더더욱 보여야 한다.
   */
  { re: /^Auto-compacted context \(([^)]+)\): (\d+) -> (\d+) tokens\.$/,
    ko: "컨텍스트를 자동 압축했습니다 ($1): $2 → $3 토큰. 앞선 대화의 일부가 모델에 전달되지 않습니다." },
  /*
   * 어림으로 막혔을 때 (2026-10-02, 종합 QA 2회차 BUG-104). 글자 수 어림은 한국어를 넉넉하게 센다(옛 토크나이저 대비 여유) —
   * 숫자를 잰 값처럼 말하지 않고, 실패도 단정하지 않는다. 아래 잰 값 문장과 같은 처방·같은 사유 코드 위치.
   */
  { re: /^Context summary was rejected; the original working messages were kept\. Continue without compacting or retry with a responding model\.$/,
    ko: "요약이 검증을 통과하지 못해 원래 작업 대화를 유지했습니다. 압축하지 않고 계속하거나 정상 응답하는 모델로 다시 시도하세요." },
  { re: /^Context compaction blocked \(([^)]+)\): ~(\d+) tokens \(estimated\), target (\d+), window (\d+)\.$/,
    ko: "대화가 매우 깁니다: 줄여서 보낼 수 없었습니다 (글자 수로 어림한 약 $2 토큰 — 실제보다 클 수 있습니다, 목표 $3, 모델이 받는 한도 $4). 모델에 따라 한도를 넘어 실패할 수 있습니다 — 그러면 새 대화로 시작하거나 붙여넣은 글을 줄여 보세요. (사유 코드: $1)" },
  { re: /^Context compaction blocked \(([^)]+)\): (\d+) tokens, target (\d+), window (\d+)\.$/,
    // 사유 코드(`$1`)는 증거라 옮기지 않되 **문장 끝으로** 보낸다 — 앞머리에 서 있으면 사용자는 코드부터 읽는다
    // (2026-09-30 종합 QA, BUG-012). 처방을 함께 말한다: 새 대화, 또는 붙여넣은 글 줄이기.
    ko: "컨텍스트 압축이 막혔습니다: 대화를 더 줄이지 못했습니다 (현재 $2 토큰, 목표 $3, 모델이 받는 한도 $4). 요청이 한도를 넘어 실패할 수 있습니다 — 새 대화로 시작하거나 붙여넣은 글을 줄여 보세요. (사유 코드: $1)" },
  // 도구 없이 나온 답을 폐기하고 다시 시킬 때 (13회차 R13-9). 화면에는 그 답이 이미
  // 흘러간 뒤이므로, 이 문장이 "왜 같은 말이 또 나오는지"의 유일한 설명이다.
  { re: /^REQUIRED_TOOL_NOT_USED: the model did not execute the explicitly required tool after recovery; the task is not verified as complete\.$/,
    ko: "REQUIRED_TOOL_NOT_USED: 복구 재시도 후에도 모델이 명시적으로 요구한 도구를 실행하지 않았습니다. 작업 완료로 확인하지 않습니다." },
  { re: /^The model answered without calling tools for a workspace\/status request; retrying with tool_choice=required\.$/,
    ko: "도구를 부르지 않은 답이라 폐기하고 도구 사용을 강제해 다시 시도합니다. 위 문단은 반영되지 않았습니다." },
  /*
   * 바로 위 재시도가 빈 답으로 끝나 먼저 받은 답을 되살릴 때 (2026-10-02, 종합 QA 2회차 BUG-102).
   * 이 항목이 없어 한국어 타임라인에 영어 문장이 그대로 떴다. "위 문단은 반영되지 않았습니다" 를 뒤집는 말이라
   * 그것을 분명히 한다.
   */
  { re: /^The forced-tool retry produced no answer; restoring the earlier response\.$/,
    ko: "다시 시도한 답이 비어 있어, 앞서 받은 답을 최종 답으로 되살렸습니다." },
  /*
   * 사고만 하고 답이 없을 때 (105회차). 처방까지 말하지 않으면 "또 실패" 로만 읽힌다.
   */
  { re: /^the model spent this turn thinking \((\d+) chars\) and produced no answer; lower the Think level or raise generation\.maxOutputTokens$/,
    ko: "모델이 이번 턴을 생각에만 썼고($1자) 답을 내놓지 않았습니다. Think 단계를 낮추거나 generation.maxOutputTokens 를 올려 보세요." },
  /*
   * 무거운 실행에서 단계를 낮췄을 때 (105회차 3차). 조용히 낮추면 "왜 계획 단계만
   * 생각을 덜 하지" 가 되고, 되돌리는 방법도 함께 말해야 선택지가 남는다.
   */
  { re: /^\[thinking mode\] level lowered to medium for this (plan-phase|plan-decomposition) turn so the answer has room; raise generation\.maxOutputTokens to keep the highest level$/,
    ko: "[사고 모드] 답이 들어갈 자리를 남기려고 이번 $1 턴의 사고 단계를 medium 으로 낮췄습니다. 최고 단계를 유지하려면 generation.maxOutputTokens 를 올리세요." },
  { re: /^Tool error; asking the model to try a different approach\.$/, ko: "도구 오류; 모델에게 다른 접근을 요청합니다." },
  // 사람이 거부한 뒤의 안내 — 거부는 도구 오류가 아니다 (종합 QA 2026-10-17, BUG-046).
  { re: /^You declined this action; asking the model for another way\.$/, ko: "거부했습니다 — 모델에게 다른 방법을 묻습니다." },
  { re: /^No answer on the approval card; asking the model for another way\.$/, ko: "승인 카드에 답이 없었습니다 — 모델에게 다른 방법을 묻습니다." },
  { re: /^\[response loop\] repeated preamble detected — injecting recovery hint \((\d+)\/(\d+)\)$/, ko: "[응답 루프] 동일 서두 반복 감지 — 복구 힌트 주입 ($1/$2)" },
  { re: /^Agent response loop: the same text preamble was repeated (\d+)\+ times\. Stopping to prevent an infinite loop\.$/, ko: "에이전트 응답 루프: 동일 서두가 $1회 이상 반복됨. 무한 루프 방지를 위해 중단합니다." },
  { re: /^context overflow persisted after (\d+) compaction attempt\(s\); giving up to avoid a loop$/, ko: "컨텍스트 오버플로가 $1회 압축 후에도 지속 — 루프 방지를 위해 중단" },
  /*
   * 이미지 입력 거절 후 텔스트 재전송 (GUI_Plan 52 B-2).
   *
   * 이 줄은 `run.recovery` 로 타임라인에 **남는** 유일한 안내다 — 같은 사실을 실은
   * `run.status` 는 실행이 끝나면 지워진다(53회차 F-23). 그러므로 여기서 무슨 일이
   * 있었는지와 **무엇을 하면 되는지**를 둘 다 말해야 한다.
   */
  { re: /^image input withheld from a remote endpoint; sent the file path instead$/, ko: "원격 endpoint 라 그림을 보내지 않고 파일 경로만 보냈습니다 — 화면 캡처에는 비밀값이 들어 있기 쉽습니다. 모델은 read_media_file 로 그 파일을 읽을 수 있습니다. 그림 자체를 보내려면 프로필의 [이미지 입력] 을 [보낸다] 로 두세요." },
  { re: /^request rejected \((\d+)\); retrying once without the image$/, ko: "요청이 거절돼($1) 그림 없이 한 번 더 보냈습니다. 이 모델이 그림을 못 받는 것일 수 있습니다 — 그렇다면 프로필의 [이미지 입력] 을 [보내지 않는다] 로 두세요." },
  { re: /^provider rejected image input \(([\s\S]+?)\); resending as a text path$/, ko: "이 모델이 그림을 받지 못해($1) 파일 경로만 보냈습니다. 모델은 read_media_file 로 그 파일을 읽을 수 있습니다. 계속 이렇게 하려면 프로필의 [이미지 입력] 을 [보내지 않는다] 로 두세요." },
  { re: /^context overflow from provider — force-compacting and retrying \(overflow recovery (\d+)\/(\d+)\)$/, ko: "provider 컨텍스트 오버플로 — 강제 압축 후 재시도 (오버플로 복구 $1/$2)" },
  { re: /^idle timeout — context compacted before retry$/, ko: "유휴 타임아웃 — 재시도 전 컨텍스트 압축됨" },
  { re: /^idle timeout — compaction made no progress; retrying with activity hint only$/, ko: "유휴 타임아웃 — 압축 효과 없음; 활동 힌트만으로 재시도" },
  { re: /^idle timeout — resending the same prompt unchanged \(server prompt cache preserved\)$/, ko: "유휴 타임아웃 — 동일 프롬프트 무변경 재전송 (서버 프롬프트 캐시 보존)" },
  { re: /^idle timeout — context below compaction threshold; retrying with activity hint only$/, ko: "유휴 타임아웃 — 컨텍스트가 압축 임계 미만; 활동 힌트만으로 재시도" },
  { re: /^idle timeout (\d+)s — resending unchanged \((\d+)\/(\d+)\)$/, ko: "유휴 타임아웃 $1초 — 무변경 재전송 ($2/$3)" },
  { re: /^ambiguity gate round (\d+)\/(\d+): scoring objective clarity$/, ko: "명확화 게이트 라운드 $1/$2: 목표 명료성 점수 산정 중" },
  { re: /^ambiguity question unanswered — proceeding with inferred answer$/, ko: "명확화 질문 무응답 — 에이전트 유추 답변으로 진행" },
  { re: /^backend idle abort persisted after (\d+) recovery attempt\(s\); stopping$/, ko: "백엔드 유휴 중단이 $1회 복구 후에도 지속 — 중단" },
  { re: /^backend idle abort; the --timeout budget is already spent, so no recovery was attempted; stopping$/, ko: "백엔드 유휴 중단 — --timeout 예산을 이미 다 써서 복구하지 않고 중단" },
  { re: /^--max-iterations (\d+): reached the total iteration limit, including auto-continue; stopping\.$/, ko: "--max-iterations $1: auto-continue 를 포함한 전체 반복 상한에 닿아 멈춥니다." },
  { re: /^plans\.json has (\d+) unreadable record\(s\); skipped them and left the file as it is\. The next save keeps a backup first\.$/, ko: "plans.json 에 읽을 수 없는 레코드가 $1개 있어 건너뛰었습니다. 파일은 그대로 두었고, 다음 저장 때 먼저 백업합니다." },
  { re: /^goals\.json has (\d+) unreadable record\(s\); skipped them and left the file as it is\. The next save keeps a backup first\.$/, ko: "goals.json 에 읽을 수 없는 레코드가 $1개 있어 건너뛰었습니다. 파일은 그대로 두었고, 다음 저장 때 먼저 백업합니다." },
  { re: /^plans\.json had (\d+) unreadable record\(s\); kept the original as (\S+) before saving\.$/, ko: "plans.json 의 읽을 수 없는 레코드 $1개 때문에 저장 전에 원본을 $2 로 보관했습니다." },
  { re: /^goals\.json had (\d+) unreadable record\(s\); kept the original as (\S+) before saving\.$/, ko: "goals.json 의 읽을 수 없는 레코드 $1개 때문에 저장 전에 원본을 $2 로 보관했습니다." },
  { re: /^idle timeout (\d+)s — compacting and retrying \((\d+)\/(\d+)\)$/, ko: "유휴 타임아웃 $1초 — 압축 후 재시도 ($2/$3)" },
  /*
   * 한도에 막힌 사람에게 **고칠 곳**을 함께 말한다 (Plan 159 ②).
   *
   * 예전 문구는 숫자만 말했다. Plan 126 이 이 한도들을 전부 설정으로 열었는데도, 막히는
   * 순간에는 어느 키를 올려야 하는지 알 수 없었다 — `bash` 를 올려 본 사용자가 다음에
   * `shell`(40) 에 막히면 같은 막막함을 다시 겪는다.
   *
   * 옛 문구도 함께 남긴다. 세션 기록·로그에 그 문장이 이미 쌓여 있고, 그것들을 다시 읽을 때
   * 번역이 빠지면 한국어 화면에 영어 한 줄이 튀어나온다.
   */
  { re: /^Tool "([\s\S]+)" called (\d+) times in one run \(limit (\d+)\); stopping to prevent a loop\. Raise ([\w.]+) to allow more\.$/,
    ko: '도구 "$1"가 한 실행에서 $2회 호출됨 (한도 $3) — 루프 방지를 위해 중단합니다. 더 늘리려면 설정 $4 를 올리세요.' },
  { re: /^Tool "([\s\S]+)" called (\d+) times in one run \(limit (\d+)\); stopping to prevent a loop\.$/, ko: '도구 "$1"가 한 실행에서 $2회 호출됨 (한도 $3) — 루프 방지를 위해 중단합니다.' },
  // plan-execute 라운드에서 센 수 — 같은 단계의 연장 · 재시도 런을 합친 수다 (2026-10-21). 위 옛 문구는 라운드 밖 실행과 저장된 기록용으로 남는다.
  { re: /^Tool "([\s\S]+)" called (\d+) times in this phase \(limit (\d+)\); stopping to prevent a loop\. Raise ([\w.]+) to allow more\.$/,
    ko: '도구 "$1"가 한 단계에서 $2회 호출됨 (한도 $3) — 루프 방지를 위해 중단합니다. 더 늘리려면 설정 $4 를 올리세요.' },
  { re: /^Tool ([\s\S]+) repeated (\d+) times with the same input; stopping to avoid a tool loop\.$/, ko: "도구 $1가 동일 입력으로 $2회 반복됨 — 도구 루프 방지를 위해 중단합니다." },
  // test/build 실패 상한 셋 (2026-10-30, 사용자 보고) — 진전(편집 뒤 통과) 이후 수 · 단계 절대 수 · 같은 명령. 실패를 검토하라는 멈춤이다.
  { re: /^Test\/build failures reached the limit: (\d+) failures since the last passing run after an edit \(limit (\d+)\); stopping so the failures can be reviewed\.$/,
    ko: "시험 · 빌드 실패가 상한에 닿았습니다: 마지막으로 편집 뒤 통과한 이후 $1회 실패 (한도 $2) — 실패를 검토할 수 있게 멈춥니다." },
  { re: /^Test\/build failures reached the limit: (\d+) test\/build failures in this phase \(limit (\d+)\); stopping so the failures can be reviewed\.$/,
    ko: "시험 · 빌드 실패가 상한에 닿았습니다: 이 단계에서 시험 · 빌드가 $1회 실패 (한도 $2) — 실패를 검토할 수 있게 멈춥니다." },
  { re: /^Test\/build failures reached the limit: (\d+) test\/build failures in one run \(limit (\d+)\); stopping so the failures can be reviewed\.$/,
    ko: "시험 · 빌드 실패가 상한에 닿았습니다: 한 실행에서 시험 · 빌드가 $1회 실패 (한도 $2) — 실패를 검토할 수 있게 멈춥니다." },
  { re: /^Test\/build failures reached the limit: the same command failed (\d+) times without passing \(limit (\d+) retries\); stopping so the failures can be reviewed\.$/,
    ko: "시험 · 빌드 실패가 상한에 닿았습니다: 같은 명령이 통과 없이 $1회 실패 (재시도 한도 $2) — 실패를 검토할 수 있게 멈춥니다." },
  /*
   * 재시도 안내 (19회차 R19-1).
   *
   * `RecoveryRecipes.ts`의 여섯 문장이다. 이 목록에 **하나도 없어서**, 재시도가 일어나는
   * 모든 경로(네트워크·타임아웃·레이트리밋·provider·권한·입력)의 안내가 한국어 화면에
   * 영어로 떴다. 실측: 죽은 엔드포인트로 보냈을 때 화면 한복판의
   * "Transient network/provider transport failure. …"
   *
   * 이것들은 서버가 보낸 말이 아니라 **우리가 쓴 문장**이므로 R12-4/R13-8이 세운 기준에서
   * 옮기는 쪽이다 — 증거가 아니다.
   *
   * timeout 문장의 `requestTimeout`과 `max tokens`는 **사용자가 실제로 바꿀 수 있는 설정**이다
   * (둘 다 `rendererWritable`, tier `basic`). 그래서 조언을 지우지 않고, 대신 그 값들이
   * 어느 화면에 있는지(`설정 › 모델·생성`)를 붙였다 — 키 이름만으로는 찾아갈 수 없다.
   */
  { re: /^Provider request timed out\. Retrying once may recover; if it repeats, lower max tokens or increase requestTimeout\.$/,
    ko: "모델 서버가 제한 시간 안에 응답하지 않았습니다. 다시 시도하면 풀릴 수 있고, 계속 반복되면 설정 › 모델·생성에서 최대 토큰을 줄이거나 requestTimeout을 늘리세요." },
  { re: /^Provider rate limit encountered\. Retrying may recover after provider-side backoff\.$/,
    ko: "모델 서버가 요청 빈도를 제한했습니다. 서버 쪽 대기가 끝나면 재시도로 풀릴 수 있습니다." },
  { re: /^Transient network\/provider transport failure\. Check local server health if retries continue to fail\.$/,
    ko: "네트워크 또는 provider 전송이 일시적으로 실패했습니다. 재시도가 계속 실패하면 로컬 서버가 살아 있는지 확인하세요." },
  { re: /^Provider\/backend failure detected\. Retry attempted — if this repeats, check backend health\.$/,
    ko: "provider/백엔드 오류가 감지되어 다시 시도했습니다. 계속 반복되면 백엔드 상태를 확인하세요." },
  { re: /^Permission is required before continuing\. Approve, deny, or adjust permission mode\.$/,
    ko: "계속하려면 권한이 필요합니다. 허용하거나 거부하거나, 권한 모드를 조정하세요." },
  { re: /^User input is required before continuing\. Answer the pending question to resume\.$/,
    ko: "계속하려면 사용자 입력이 필요합니다. 대기 중인 질문에 답하면 이어집니다." },
  /*
   * 같은 결함을 쓸어 본 결과 (19회차 R19-1 swept).
   *
   * `ProviderFetch.ts`가 던지는 문장이다. 위의 recipe와 달리 이쪽은 **최종 실패**의
   * "원인:" 줄로 흘러간다(`DesktopAgentRuntime`의 `error` 갈래). 역시 우리가 쓴 문장이라
   * 옮기는 쪽인데 목록에 없었다.
   *
   * 바로 위의 `Provider request timed out\.` 규칙과 헷갈리지 않는다 — 저쪽은 마침표로,
   * 이쪽은 `after …ms`로 끝나 앵커가 겹치지 않는다.
   */
  { re: /^Provider request timed out after (\d+)ms$/, ko: "모델 서버가 $1ms 안에 응답하지 않아 시간이 초과됐습니다." },
  /*
   * 권한 정책이 내는 나머지 사유 (21회차 후속).
   *
   * 13회차 R13-8이 이 부류를 처음 옮기면서 "사용자가 [허용]/[거부]를 누르기 **직전에**
   * 읽는 것이라 다른 자리의 영어보다 비싸다"고 적었는데, 그때 `ask` 갈래의 고정 문장만
   * 넣고 **값이 끼워지는 문장과 `deny` 갈래를 빠뜨렸다.** 21회차 평가에서 승인 카드에
   * `RUN(auto) mode: critical network action requires confirmation.` 이 그대로 뜬 것을
   * 보고 전수 확인했더니 열 개가 남아 있었다.
   *
   * `ask` 는 승인 카드로, `deny` 는 도구 오류 메시지로 화면에 닿는다
   * (`ToolExecutor` 가 `decision.reason` 을 그대로 실어 보낸다).
   *
   * **`[careful:lane] …` 와 `[lane] …` 는 넣지 않는다.** 그것은 분류기가 만든 증거이고,
   * R12-4가 HTTP 오류 본문에 대해 세운 기준이 그대로 적용된다 — 증거는 옮기지 않는다.
   */
  { re: /^Tool "([\s\S]+)" is disabled by permissions\.toolAccess\.disabledTools\.$/,
    ko: '도구 "$1"는 permissions.toolAccess.disabledTools 에서 꺼져 있습니다.' },
  { re: /^Tool "([\s\S]+)" is protected by permissions\.toolAccess\.protectedTools and always requires confirmation\.$/,
    ko: '도구 "$1"는 permissions.toolAccess.protectedTools 로 보호돼 있어 항상 확인이 필요합니다.' },
  { re: /^readOnly permission mode blocks write-light tools \(including multi_agent\/delegate_task\)\. Switch to workspaceWrite to run multi-edit or delegate work\.$/,
    ko: "readOnly 권한 모드는 가벼운 쓰기 도구(multi_agent·delegate_task 포함)를 막습니다. 멀티에디트나 위임 작업을 하려면 workspaceWrite 로 바꾸세요." },
  { re: /^RUN\(auto\) mode: careful is enabled — ([\s\S]+) action requires confirmation\.$/,
    ko: "실행 모드: careful 이 켜져 있어 $1 동작에 확인이 필요합니다." },
  /*
   * 승인창이 **왜** 위험한지 말한다 (57회차 개선안 2).
   *
   * 종전에는 "위험한 execute 동작이라 확인이 필요합니다" 뿐이었다. 실측에서 그 문장 아래
   * 놓인 명령은 `npm install uuid` — 보기에 지극히 평범하다. 무엇이 위험한지 없이 물으면
   * 누르고 지나가는 것이 정상 반응이고, 그러면 게이트가 있으나 마나가 된다.
   *
   * 분류기는 이미 정확한 사유를 만들어 놓고 있었고 정책이 그것을 버렸다. 이제 뒤에 붙인다.
   *
   * 아래 규칙이 **critical 사유 전부**를 덮는 이유: 꼬리가 붙으면 아래 일반 규칙의 `$`
   * 앵커가 더는 맞지 않는다. 하나라도 빠뜨리면 그 경우에만 한국어 화면에 영어 두 문장이
   * 남는다 — 21회차에 이 표가 열 개를 빠뜨려 겪은 것과 같은 일이다.
   *
   * 사유가 없는 critical(network, 민감 파일 쓰기)은 꼬리가 없으므로 일반 규칙이 받는다.
   */
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Workspace has no ([\w.]+); the package manager searches upward, so this installs into the parent project outside the workspace\.$/,
    ko: "실행 모드: 작업공간에 $2 이(가) 없어 패키지 매니저가 상위 폴더로 올라갑니다 — 이 설치는 작업공간 밖 상위 프로젝트를 바꿉니다." },
  // 2026-11-04 QA BUG-031: 손상된 저장 파일 보관 알림.
  { re: /^plans\.json was corrupted; kept it as (\S+) and started with an empty plan list\.$/,
    ko: "plans.json 이 손상되어 $1 로 보관하고 빈 계획 목록으로 시작합니다." },
  { re: /^goals\.json was corrupted; kept it as (\S+) and started with an empty goal list\.$/,
    ko: "goals.json 이 손상되어 $1 로 보관하고 빈 목표 목록으로 시작합니다." },
  // 2026-11-04 QA BUG-005: Python 패키지 설치. `$2` 는 패키지 이름이나 그 대체 문구다.
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Installs|Removes|Changes) ([\s\S]+?) in a conda environment, outside the workspace\. An environment inside the workspace \(for example conda create -p \.\/env\) needs no approval\.$/,
    ko: "실행 모드: conda 환경의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 환경(예: conda create -p ./env)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Installs|Removes|Changes) ([\s\S]+?) in (?:the user-level pipx environments|the user-level uv tools|the Python versions uv manages), outside the workspace\. Installing it into a virtual environment inside the workspace needs no approval\.$/,
    ko: "실행 모드: 사용자 전역 도구 환경의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 가상환경에 설치하면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Installs ([\s\S]+?) in the active Python environment, outside the workspace\. A virtual environment inside the workspace \(for example \.venv\/Scripts\/python -m pip\) needs no approval\.$/,
    ko: "실행 모드: $2 을(를) 지금 활성화된 Python 환경에 설치합니다 — 작업 폴더 밖입니다. 작업 폴더 안의 가상환경(예: .venv/Scripts/python -m pip)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Removes|Changes) ([\s\S]+?) in the active Python environment, outside the workspace\. A virtual environment inside the workspace \(for example \.venv\/Scripts\/python -m pip\) needs no approval\.$/,
    ko: "실행 모드: 지금 활성화된 Python 환경의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 가상환경(예: .venv/Scripts/python -m pip)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Installs|Removes|Changes) ([\s\S]+?) in the user site-packages, outside the workspace\. A virtual environment inside the workspace \(for example \.venv\/Scripts\/python -m pip\) needs no approval\.$/,
    ko: "실행 모드: 사용자 site-packages 의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 가상환경(예: .venv/Scripts/python -m pip)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Installs|Removes|Changes) ([\s\S]+?) in the user-level pipx environments, outside the workspace\. A virtual environment inside the workspace \(for example \.venv\/Scripts\/python -m pip\) needs no approval\.$/,
    ko: "실행 모드: 사용자 pipx 환경의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 가상환경(예: .venv/Scripts/python -m pip)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. (?:Installs|Removes|Changes) ([\s\S]+?) in a conda environment, outside the workspace\. A virtual environment inside the workspace \(for example \.venv\/Scripts\/python -m pip\) needs no approval\.$/,
    ko: "실행 모드: conda 환경의 $2 을(를) 바꿉니다 — 작업 폴더 밖입니다. 작업 폴더 안의 환경(conda --prefix ./env)을 쓰면 묻지 않습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command references a path outside the workspace\.$/,
    ko: "실행 모드: 이 명령이 작업공간 밖의 경로를 가리킵니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command may expose credentials or tokens\.$/,
    ko: "실행 모드: 이 명령이 자격 증명이나 토큰을 노출할 수 있습니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command name is assembled or decoded at run time and cannot be classified\.$/,
    ko: "실행 모드: 명령 이름이 실행 시점에 조립·복호화되어 무엇이 실행될지 미리 알 수 없습니다." },
  // 종합 QA 2026-10-17, 5차 독립 검토 M1 · 6차 H1 — 판정 상한(길이 · 래퍼 깊이 · 처리량). 5차 L2 의 git 설정 사유는 6차 M2 에서
  // critical 이 아니라 opaque(공통 사유)가 되어 없어졌다.
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command is too complex to classify; it requires explicit review\.$/,
    ko: "실행 모드: 명령이 너무 복잡해(겹친 셸 래퍼 등) 판정하지 않았습니다 — 직접 확인해 주세요." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command is too long to classify; it requires explicit review\.$/,
    ko: "실행 모드: 명령이 너무 길어 판정하지 않았습니다 — 직접 확인해 주세요." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Shell wrappers are nested too deeply to classify; the command requires explicit review\.$/,
    ko: "실행 모드: 셸 래퍼(bash -c · cmd /c 등)가 너무 깊게 겹쳐 판정하지 않았습니다 — 직접 확인해 주세요." },
  // QA1029 T3: 판정기가 예외로 끝나면 승인을 묻는 쪽으로 닫는다(BashValidation.classifyBashCommand).
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command could not be classified; it requires explicit review\.$/,
    ko: "실행 모드: 명령을 판정하지 못했습니다 — 직접 확인해 주세요." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command uses sudo\/doas privilege escalation\.$/,
    ko: "실행 모드: 이 명령이 sudo·doas 로 권한을 승격합니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command pipes downloaded content into a shell\/interpreter \(remote code execution\)\.$/,
    ko: "실행 모드: 내려받은 내용을 셸·인터프리터로 그대로 흘려보냅니다 — 원격 코드 실행입니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command matches destructive operation patterns\.$/,
    ko: "실행 모드: 이 명령이 파괴적 동작 패턴에 걸립니다." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command moves, renames, or deletes files — requires confirmation\.$/,
    ko: "실행 모드: 이 명령이 파일을 옮기거나 이름을 바꾸거나 지웁니다." },
  // 종합 QA 2026-10-17 A2 — 인라인 코드·변수 경로는 쓰는 곳을 미리 볼 수 없어 묻는다.
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command runs inline code or uses a path built from a variable, so its file effects cannot be checked against the workspace boundary\.$/,
    ko: "실행 모드: 이 명령은 인라인 코드를 실행하거나 변수로 만든 경로를 써서, 작업 폴더 밖에 쓰는지 미리 확인할 수 없습니다." },
  // 종합 QA 2026-10-17 r7 L2 — git 이 명령으로 실행하는 설정(pager · editor · 훅 경로 등)은 공통 opaque 사유와 이유가 다르다.
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command sets a git option \(config value or GIT_\* variable\) that git runs as a command, so what it runs cannot be checked against the workspace boundary\.$/,
    ko: "실행 모드: 이 명령은 git 이 명령으로 실행하는 설정(pager · editor · 훅 경로 · GIT_* 환경 변수 등)을 지정합니다 — 그 명령이 작업 폴더 밖에 쓰는지 미리 확인할 수 없습니다." },
  // 종합 QA 2026-10-17 P2-7 — 엄격 모드(run.confirmScriptExecution): 스크립트 파일의 내부 동작은 판정하지 않으므로 묻는다.
  { re: /^RUN\(auto\) mode: critical ([\s\S]+?) action requires confirmation\. Command runs a script file whose contents are not checked; strict mode \(run\.confirmScriptExecution\) confirms script runs, except scripts a build tool runs \(npm run, make\)\.$/,
    ko: "실행 모드: 이 명령은 스크립트 파일을 실행합니다. 파일 안에서 무엇을 하는지는 판정하지 않으며, 엄격 모드(run.confirmScriptExecution)가 켜져 있어 확인을 받습니다(npm run · make 등 빌드 도구가 돌리는 스크립트는 제외)." },
  { re: /^RUN\(auto\) mode: critical ([\s\S]+) action requires confirmation\.$/,
    ko: "실행 모드: 위험한 $1 동작이라 확인이 필요합니다." },
  { re: /^AUTO mode does not override the readOnly permission mode — mutating, network, and shell actions stay blocked\. Switch permissions\.defaultMode to workspaceWrite to use AUTO\.$/,
    ko: "AUTO 모드도 readOnly 권한 모드를 넘지 않습니다. 쓰기·네트워크·셸 동작은 계속 막힙니다. AUTO 를 쓰려면 permissions.defaultMode 를 workspaceWrite 로 바꾸세요." },
  { re: /^AUTO mode: careful is enabled — ([\s\S]+) action requires confirmation\. Run \/careful off to restore full autonomy\.$/,
    ko: "AUTO 모드지만 careful 이 켜져 있어 $1 동작에 확인이 필요합니다. /careful off 로 전권 자율을 되돌릴 수 있습니다." },
  /*
   * 이 줄은 손으로 세지 않고 **가드가 찾아냈다** (`test/permission-reason-i18n.test.ts`).
   * 열 개를 눈으로 훑어 다 옮겼다고 생각한 뒤 전수 테스트가 열한 번째를 내놓았다 —
   * 이 부류의 결함이 왜 사람 눈으로 안 잡히는지 그 자체가 증거다.
   */
  { re: /^([A-Z-]+) mode requires approval for ([\s\S]+) tools \(dangerFullAccess overridden\)\.$/,
    ko: "$1 모드에서는 $2 도구에 승인이 필요합니다 (dangerFullAccess 를 덮어씀)." },
  { re: /^Freeze scope is active; shell command requires approval to confirm it stays inside: ([\s\S]+)$/,
    ko: "동결 범위가 켜져 있습니다. 셸 명령이 그 안에 머무는지 확인하기 위해 승인이 필요합니다: $1" },
  /*
   * `writeScope` 쪽이 **먼저**다.
   *
   * 바로 아래 일반 규칙(`Freeze scope blocks X outside: …`)이 이 문장도 삼킨다 —
   * `$1` 에 "write_file writeScope" 가 통째로 들어가 "도구 이름"인 척하게 된다.
   * `localizeRuntimeMessage` 는 먼저 맞는 규칙에서 멈추므로 순서가 곧 의미다.
   */
  { re: /^Freeze scope blocks ([\s\S]+) writeScope outside: ([\s\S]+)$/,
    ko: "동결 범위가 $1 의 writeScope 를 막았습니다 — 범위 밖: $2" },
  { re: /^Freeze scope blocks ([\s\S]+) outside: ([\s\S]+)$/,
    ko: "동결 범위가 $1 를 막았습니다 — 범위 밖: $2" },
  { re: /^MULTI-EDIT mode delegates implementation to sub-agents — use multi_agent or delegate_task instead of editing files directly\. Direct file edits are not permitted in this mode\.$/,
    ko: "MULTI-EDIT 모드는 구현을 하위 에이전트에 위임합니다 — 파일을 직접 고치지 말고 multi_agent 또는 delegate_task 를 쓰세요. 이 모드에서는 직접 편집이 허용되지 않습니다." },
  { re: /^MULTI-EDIT mode delegates implementation to sub-agents — run programs, tests, and shell commands inside a sub-agent via multi_agent or delegate_task instead of executing directly\. Use read_file\/grep\/glob for analysis\. \(Exception: if delegation fails because the workspace is not a git repository, run `git init` directly first — that bootstrap command is permitted\.\)$/,
    ko: "MULTI-EDIT 모드는 구현을 하위 에이전트에 위임합니다 — 프로그램·테스트·셸 명령을 직접 실행하지 말고 multi_agent 또는 delegate_task 안에서 실행하세요. 분석에는 read_file·grep·glob 을 씁니다. (예외: 작업공간이 git 저장소가 아니어서 위임이 실패하면 `git init` 을 먼저 직접 실행해도 됩니다.)" },
  /*
   * 읽지 않은 파일을 덮으려 할 때의 거절 (26회차 R26-4).
   *
   * 이 문장은 "내 파일이 왜 안 바뀌었는가" 를 설명하는 자리다 — 읽고 다음 행동을 정하는
   * 글이라 권한 사유(13회차 R13-8)와 같은 부류다. 실측: 한국어 화면의 도구 카드에
   * "write_file would overwrite an existing file (src/discount.js) that has not been read…".
   *
   * 배선은 이미 있었다 — `DesktopAgentRuntime` 의 `tool-error` 갈래가
   * `localizeRuntimeMessage(event.message, "ko")` 를 부른다. 없던 것은 이 규칙뿐이다.
   */
  // 기억의 범위가 실행에서 대화로 바뀌어 원문이 "in this conversation" 이 됐다 (종합 QA 2026-10-17, 검토 LOW-8). 예전 문구(run)도 옮긴다 —
  // 저장된 기록 · 옛 버전 하위 프로세스가 그 문구를 낼 수 있다.
  { re: /^write_file would overwrite an existing file \(([\s\S]+)\) that has not been read in this (?:run|conversation)\. Call read_file first to see its current content \(or use edit_file for a targeted change\), then retry write_file\.$/,
    ko: "$1 은(는) 이미 있는 파일인데 이 대화에서 읽지 않았습니다. read_file 로 현재 내용을 먼저 확인하거나(부분 수정이면 edit_file 을 쓰세요), 그 뒤에 write_file 을 다시 시도하세요." },
  // 압축이 읽은 기억을 지운 기존 파일 — 차단은 같고 사유가 다르다 (2026-10-22 QA 후속, V-BUG-011).
  { re: /^write_file would overwrite an existing file \(([\s\S]+)\) that was read earlier in this conversation, but that read was dropped from the context by compaction\. Call read_file again to see its current content \(or use edit_file for a targeted change\), then retry write_file\.$/,
    ko: "$1 은(는) 이 대화에서 앞서 읽었지만, 대화 압축으로 그 읽은 내용이 맥락에서 빠졌습니다. read_file 로 현재 내용을 다시 확인하거나(부분 수정이면 edit_file 을 쓰세요), 그 뒤에 write_file 을 다시 시도하세요." },
  // 같은 가드의 둘째 사유 — 본 뒤 디스크가 바뀐 파일 (종합 QA 2026-10-17, 신선도 가드). 경로에 쉼표가 있어도 마지막 ", which" 에서 끊는다.
  { re: /^write_file would overwrite ([\s\S]+), which changed on disk since you last read or wrote it\. Call read_file again to see its current content \(or use edit_file for a targeted change\), then retry write_file\.$/,
    ko: "$1 은(는) 마지막으로 읽거나 쓴 뒤 디스크에서 바뀌었습니다. read_file 로 현재 내용을 다시 확인하거나(부분 수정이면 edit_file 을 쓰세요), 그 뒤에 write_file 을 다시 시도하세요." },
  /*
   * 35회차 QA BUG-003 — 남아 있던 영어 세 줄.
   *
   * 바로 위 규칙이 같은 사유로 이미 들어와 있었다("배선은 이미 있었다 … 없던 것은 이
   * 규칙뿐이다"). 그때 **한 문자열만** 채웠고 나머지는 그대로였다. 실측에서 한국어 화면에
   * 이렇게 나왔다.
   *
   *   도구 카드 사유    path must stay inside the workspace
   *   상태 줄          waiting 60s for your approval of write_file
   *   변경 사항 이력    bash 실패Denied by user.
   *
   * 특히 첫 줄은 **왜 실패했는지 알려 주는 유일한 자리**다. 그것이 영어면 한국어만 쓰는
   * 사용자는 원인을 알 길이 없다.
   */
  { re: /^path must stay inside the workspace$/,
    ko: "작업공간 밖의 경로는 사용할 수 없습니다." },
  { re: /^waiting (\d+)s for your approval of ([\w-]+)$/,
    ko: "$2 승인을 $1초째 기다리는 중입니다." },
  { re: /^Denied by user\.$/, ko: "사용자가 거부했습니다." },
  { re: /^Approved by user\.$/, ko: "사용자가 허용했습니다." },
  /*
   * 인자 오류 — Plan 162 (QA v50 BUG-018).
   *
   * 이 문장들만 영어로 남아 있었다. 같은 파일 스물여덟 줄 아래의 "보낼 내용이 없습니다" 는
   * 한국어였으니, 언어를 알 수 없는 단계여서가 아니라 그냥 빠진 것이다. 실행을 시작하기도
   * 전에 만나는 문장이라 **처음 쓰는 사람이 가장 먼저 보는 글**이기도 하다.
   */
  /*
   * 옵션 이름을 `\w` 로 잡지 않는다. `\w` 는 ASCII 전용이라, 한글이 섞인 오타
   * (`--그런옵션없음`)를 놓쳐 그 줄만 영어로 남는다 — 실측으로 걸렸다.
   */
  { re: /^Invalid value for --([^\s:]+): expected a finite number in \[([^\]]+)\]\.$/,
    ko: "--$1 값이 올바르지 않습니다: [$2] 범위의 유한한 숫자여야 합니다." },
  /*
   * 목록형은 일반형보다 **먼저** 와야 한다. 아래의 `([\s\S]+)` 가 탐욕적이라 괄호까지
   * 통째로 삼키고, 그러면 "가능한 값" 부분만 영어로 남는다.
   */
  { re: /^Invalid value for --([^\s:]+): ([\s\S]+) \(expected one of: ([^)]+)\)$/,
    ko: "--$1 값이 올바르지 않습니다: $2 — 가능한 값: $3" },
  { re: /^Invalid value for --([^\s:]+): ([\s\S]+)$/, ko: "--$1 값이 올바르지 않습니다: $2" },
  /*
   * QA v52 (BUG-052-02): 폴더를 `--session` 에 주면 전에는 **그 폴더를 옮겼다.** 이제는
   * 손대지 않고 멈추므로, 멈춘 이유와 다음에 할 일을 같이 말한다.
   */
  { re: /^Session path is not a file: ([\s\S]+)$/,
    ko: "--session 이 가리키는 곳이 파일이 아닙니다(폴더로 보입니다): $1\n대화 파일 하나를 지정하세요. sessions list 로 있는 대화의 경로를 확인할 수 있습니다." },
  { re: /^Missing value for --([^\s:]+)\.$/, ko: "--$1 에 값이 없습니다." },
  { re: /^Unknown option: --([^\s]+)$/, ko: "알 수 없는 옵션입니다: --$1" },
  // 4차 QA 묶음 D — CLI 인자 · 입력 경로 (CliArgs.ts · PromptFile.ts · main.ts).
  { re: /^Invalid URL for (.+?): ([\s\S]+?) \(expected an http:\/\/ or https:\/\/ address such as (\S+)(?: — [^)]*)?\)$/,
    ko: "$1 값이 올바른 주소가 아닙니다: $2 — http:// 또는 https:// 로 시작하는 주소여야 합니다(예: $3). http:// 가 빠졌다면 앞에 붙이세요." },
  { re: /^--session path contains a character Windows does not allow in file names \(([^)]*)\): ([\s\S]+)$/,
    ko: "--session 경로에 Windows 가 파일 이름에 허용하지 않는 문자($1)가 있습니다: $2\n다른 경로를 지정하세요. 드라이브 문자(C:) 외에는 < > : \" | ? * 를 쓸 수 없습니다." },
  { re: /^--prompt-file must be an absolute path\.$/, ko: "--prompt-file 은 절대 경로여야 합니다." },
  { re: /^--prompt-file does not exist\.$/, ko: "--prompt-file 이 가리키는 파일이 없습니다." },
  { re: /^--prompt-file must be a regular file\.$/, ko: "--prompt-file 은 일반 파일이어야 합니다(폴더 · 링크는 안 됩니다)." },
  { re: /^--prompt-file is too large \(over (\d+) bytes\)\.$/, ko: "--prompt-file 이 너무 큽니다(최대 $1 바이트)." },
  { re: /^--prompt-file could not be read\.$/, ko: "--prompt-file 을 읽지 못했습니다." },
  { re: /^--prompt-file cannot be combined with a prompt argument\.$/, ko: "--prompt-file 은 프롬프트 인자와 함께 쓸 수 없습니다." },
  { re: /^`run -` reads the whole prompt from standard input and cannot be combined with other prompt text\.$/,
    ko: "`run -` 는 프롬프트 전체를 표준 입력에서 읽으므로 다른 프롬프트 글과 함께 쓸 수 없습니다." },
  { re: /^`run -` reads the prompt from standard input, but standard input is a terminal\. [\s\S]+$/,
    ko: "`run -` 는 표준 입력에서 프롬프트를 읽는데 표준 입력이 터미널입니다. 파이프나 리디렉션으로 글을 넘기세요(예: type prompt.txt | connect-code-cli run -). 또는 --prompt-file <절대 경로> 를 쓰세요." },
  { re: /^standard input is too large \(over (\d+) bytes\)\.$/, ko: "표준 입력이 너무 큽니다(최대 $1 바이트)." },
  { re: /^standard input could not be read\.$/, ko: "표준 입력을 읽지 못했습니다." },
  { re: /^standard input is not valid UTF-8 text\. [\s\S]+$/, ko: "표준 입력이 올바른 UTF-8 텍스트가 아닙니다. UTF-8(또는 BOM 있는 UTF-16)로 저장해 다시 시도하세요." },
  { re: /^--cwd kept (\d+) of (\d+) chats \(the others belong to another or an unknown workspace\); omit --cwd to list all\.$/,
    ko: "--cwd 로 대화 $2개 중 $1개만 남겼습니다(나머지는 다른 작업공간이거나 작업공간을 모르는 대화입니다). 전부 보려면 --cwd 를 빼세요." },
  { re: /^Unknown command: ([\s\S]+)$/, ko: "알 수 없는 명령입니다: $1" },
  { re: /^--cwd is not an existing directory: ([\s\S]+)$/,
    ko: "--cwd 가 존재하는 폴더가 아닙니다: $1" },
  /*
   * 계획 실행기(`PlanOrchestrator` · `runPlanLoop`)가 답으로 내는 문구 (종합 QA 2026-10-17, A5).
   * 데스크톱의 `/plan-execute` 는 이 문구를 실행의 마지막 답으로 보인다 — 한국어 화면의 마지막 줄이 영어였다.
   * 자주 끝나는 형태만 옮긴다. 나머지는 이 모듈의 규칙대로 영어 그대로 간다.
   */
  { re: /^Completed phase: ([\s\S]+)$/, ko: "단계를 마쳤습니다: $1" },
  { re: /^Plan completed\.$/, ko: "계획의 모든 단계를 마쳤습니다." },
  { re: /^Phase completed: review approved\.$/, ko: "검토 승인으로 단계를 마쳤습니다." },
  { re: /^Plan paused: run stopped by user\.$/, ko: "사용자가 실행을 멈춰 계획을 일시 중지했습니다." },
  { re: /^Plan paused: stopped by user \(user_cancelled\)\.$/, ko: "사용자가 실행을 멈춰 계획을 일시 중지했습니다 (user_cancelled)." },
  // QA1029 CLI-BUG-012: lease 를 잃어 끊긴 중단 — 사용자가 멈춘 것이 아니라는 점과 할 일이 먼저 온다. 영어 사유 원문은 뒤에 둔다.
  { re: /^(Plan|Phase|Goal) paused: this run lost its session run lease \(lease_lost, ([a-z-]+)\) — you did not cancel it\. ([\s\S]+)$/,
    ko: "실행이 이 대화의 실행 임대(lease)를 잃어 멈췄습니다 — 사용자가 멈춘 것이 아닙니다. 다른 Connect-Code 실행(CLI · VS Code 창 · 데스크톱 앱)이 같은 대화를 쓰고 있으면 그것을 끝낸 뒤 재개하세요. (lease_lost, $2) $3" },
  // QA1029 1.7.4 재검증 DESKTOP-R-004: 종료 코드를 하나도 확인하지 못한 검증 단계.
  { re: /^Phase paused: verification result could not be confirmed — (\d+) check command\(s\) ended with an unknown exit code [\s\S]*? then resume\. ([\s\S]*)$/,
    ko: "검증 결과를 확인할 수 없음 — 검증 명령 $1개가 모두 종료 코드를 알 수 없게 끝났고(`Select-Object -First` 같은 파이프가 출력을 끊음) 통과를 증명한 명령이 없어 이 단계를 검증됨으로 기록하지 않았습니다. `Select-Object -First` 대신 `Select-Object -Last` 를 쓰거나 전체 출력을 파일로 남겨 읽은 뒤 재개하세요. $2" },
  { re: /^Phase paused: the model answered in text without calling a tool, even after being required to \(REQUIRED_TOOL_NOT_USED\) — no tool ran or failed, and this is not a provider problem\. ([\s\S]+)$/,
    ko: "단계를 일시 중지했습니다: 모델이 도구 사용을 요구받고도 도구를 부르지 않고 글로만 답했습니다 (REQUIRED_TOOL_NOT_USED). 실패한 도구는 없고 서버 문제도 아닙니다. $1" },
  /*
   * 단계 반복 예산의 자동 연장과 그 상한 (종합 QA 2026-10-17, 단계마다 멈춤). 숫자 · 단계 id · 명령 · 설정 키는 그대로 둔다 —
   * 사용자가 그대로 치거나 설정에서 찾을 값이다. 뜻(진척 중이라 이어 간다 / 예산을 다 써서 멈췄다)과 다음 행동이 먼저 온다.
   */
  { re: /^Phase ([^:\s]+): iteration budget (\d+) reached with progress — continuing \(extension (\d+)\/(\d+)\)\.$/,
    ko: "단계 $1: 진척 중에 반복 예산($2회)을 다 써서 새 예산으로 이어 갑니다 (연장 $3/$4)." },
  { re: /^Phase paused: the phase used its iteration budget \((\d+) × (\d+) runs, plan\.phaseMaxIterations\) while still making progress — resume to continue with a fresh budget \(([^)]+)\), or raise plan\.phaseMaxIterations \/ split the phase\.$/,
    ko: "단계가 진척 중이었지만 반복 예산($1회 × $2번 실행, plan.phaseMaxIterations)을 다 써서 멈췄습니다. 재개하면 새 예산으로 이어 갑니다($3). 또는 plan.phaseMaxIterations 를 올리거나 단계를 나누세요." },
  // 연장 총량이 사용자의 runtime.maxIterations 에 닿아 멈춤 (종합 QA 2026-10-17, 1.6.48 회귀 측정 qa-b).
  { re: /^Phase paused while still making progress: the phase used (\d+) iterations in (\d+) runs?, and another run of up to (\d+) iterations would exceed runtime\.maxIterations \((\d+)\) — resume to continue with a fresh budget \(([^)]+)\), or raise runtime\.maxIterations \/ split the phase\.$/,
    ko: "단계가 진척 중이었지만 멈췄습니다: $2번 실행에 $1회를 반복했고, 한 번 더 실행하면(최대 $3회) runtime.maxIterations($4)를 넘습니다. 재개하면 새 예산으로 이어 갑니다($5). 또는 runtime.maxIterations 를 올리거나 단계를 나누세요." },
  { re: /^Phase paused: the plan token budget \((\d+)\/(\d+) tokens, plan\.planTokenBudget\) was reached while the phase was still making progress — resume to continue \(([^;]+); an explicit resume extends the token budget\), or raise plan\.planTokenBudget\.$/,
    ko: "단계가 진척 중이었지만 계획 토큰 예산($1/$2 토큰, plan.planTokenBudget)에 닿아 멈췄습니다. 재개하면 이어 갑니다($3 — 명시적 재개는 토큰 예산을 늘립니다). 또는 plan.planTokenBudget 을 올리세요." },
  // 도구별 호출 상한으로 멈춘 단계 — 실패가 아니라 한도이고, 올릴 설정 키를 말한다 (2026-10-21, D6).
  { re: /^Phase paused: LLM turn ended with tool_error \(a tool reached its call limit — no tool failed and this is not a provider problem\)\. Tool "([^"]+)" called (\d+) times in (?:this phase|one run) \(limit (\d+)\); stopping to prevent a loop\. Raise ([\w.]+) to allow more\. Resume to continue with a fresh count \(([^)]+)\)\.$/,
    ko: '단계를 멈췄습니다: 도구 "$1"가 $2회 호출되어 한도($3)에 닿았습니다 — 도구가 실패한 것도, provider 문제도 아닙니다. 재개하면 새로 세며 이어 갑니다($5). 더 허용하려면 설정 $4 를 올리세요.' },
  // 같은 멈춤인데 파일을 바꾸지 않아 엔진이 곧바로 다시 도는 경우 — 사람에게 재개를 청하지 않는다 (2026-10-21, 최종 QA D1).
  { re: /^Phase paused: LLM turn ended with tool_error \(a tool reached its call limit — no tool failed and this is not a provider problem\)\. Tool "([^"]+)" called (\d+) times in (?:this phase|one run) \(limit (\d+)\); stopping to prevent a loop\. Raise ([\w.]+) to allow more\. No files were changed, so the phase is retried automatically with a fresh count\.$/,
    ko: '단계를 멈췄습니다: 도구 "$1"가 $2회 호출되어 한도($3)에 닿았습니다 — 도구가 실패한 것도, provider 문제도 아닙니다. 바뀐 파일이 없어 단계를 수를 새로 세며 자동으로 다시 돌립니다. 더 허용하려면 설정 $4 를 올리세요.' },
  // test/build 실패 상한으로 멈춘 단계 (2026-10-30, 사용자 보고) — 진짜 실패라 검토 게이트로 간다. 런타임 문장은 위 규칙으로 옮기고,
  // 마지막 도구 실패의 원문(시험 출력)과 끝의 "Next: …" 명령은 그대로 둔다.
  // 끝은 둘 중 하나다: 사람을 기다리면 "Next: /plan-execute …", 엔진이 곧바로 다시 돌면 자동 재시도 문장. 도구 실패 원문(시험 출력)에
  // " Next: " 가 들어 있어도 잘리지 않게 원문은 욕심껏 잡고 끝을 "Next: /plan-execute" 로 고정한다 (독립 검토 S4).
  { re: /^Phase paused: test\/build commands kept failing and reached the test\/build failure limit — this is not a provider problem\. (Test\/build failures reached the limit: [\s\S]+? stopping so the failures can be reviewed\.)(?: Last tool failure: ([\s\S]+))? (?:Next: (\/plan-execute[\s\S]*)|(No files were changed, so the phase is retried automatically\.))$/,
    ko: (_all: string, limit: string, detail: string | undefined, next: string | undefined) =>
      `단계를 멈췄습니다: 시험 · 빌드 명령이 계속 실패해 실패 상한에 닿았습니다 — provider 문제가 아닙니다. ${localizeRuntimeMessage(limit, "ko")}${detail ? ` 마지막 도구 실패: ${detail}` : ""} ${next !== undefined ? `다음: ${next}` : "바뀐 파일이 없어 단계를 자동으로 다시 돌립니다."}` },
  /*
   * 반복 상한 멈춤의 나머지 갈래 · 연속 멈춤 상한 · 토큰 예산 · 상태 줄 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005).
   * 문장은 `PlanOrchestrator` 가 만들고 여기서 옮긴다. 끝의 "Next: …" 는 그대로 칠 명령이라 옮기지 않는다.
   */
  { re: /^Phase (\S+) paused \(([\w-]+)\)\.$/, ko: "단계 $1 일시 중지 ($2)." },
  { re: /^Phase paused: the phase reached its iteration limit \((\d+) iterations, ([\w.]+)\) without changing any file — retrying automatically \(pause (\d+)\/(\d+)\)\. If it keeps stopping, raise ([\w.]+) or split the phase\.$/,
    ko: "단계가 파일을 하나도 바꾸지 못한 채 반복 상한($1회, $2)에 닿아 멈췄습니다 — 자동으로 다시 시도합니다(멈춤 $3/$4). 계속 멈추면 $5 를 올리거나 단계를 나누세요." },
  { re: /^Phase paused: the phase reached its iteration limit \((\d+) iterations, ([\w.]+)\) without changing any file — no automatic retry \(pause (\d+)\/(\d+)\)\. Raise ([\w.]+) or split the phase, then resume\. Next: ([\s\S]+)$/,
    ko: "단계가 파일을 하나도 바꾸지 못한 채 반복 상한($1회, $2)에 닿아 멈췄습니다 — 자동 재시도는 하지 않습니다(멈춤 $3/$4). $5 를 올리거나 단계를 나눈 뒤 재개하세요. 다음: $6" },
  { re: /^Phase paused: the phase reached its iteration limit \((\d+) iterations, ([\w.]+)\) after it had already applied changes — review them, then accept or redo the phase; raise ([\w.]+) if it needs more iterations\. Next: ([\s\S]+)$/,
    ko: "단계가 이미 파일을 바꾼 뒤 반복 상한($1회, $2)에 닿아 멈췄습니다 — 바뀐 내용을 검토한 뒤 그대로 승인하거나 단계를 다시 하세요. 반복이 더 필요하면 $3 를 올리세요. 다음: $4" },
  { re: /^Phase paused: LLM turn ended with ([\w-]+) after this phase already applied changes — review them, then accept or redo the phase\. Next: ([\s\S]+)$/,
    ko: "단계가 이미 파일을 바꾼 뒤 멈췄습니다($1) — 바뀐 내용을 검토한 뒤 그대로 승인하거나 단계를 다시 하세요. 다음: $2" },
  { re: /^Plan failed: consecutive phase pauses cap reached \((\d+)\/(\d+)\) at phase (\S+) — it kept reaching its iteration limit \(([\w.]+)\) without changing any file\. Raise ([\w.]+) or split the phase, then resume\. Next: ([\s\S]+)$/,
    ko: "연속 멈춤 상한($1/$2)에 닿아 계획이 실패했습니다 — 단계 $3 이(가) 파일을 하나도 바꾸지 못한 채 반복 상한($4)에 거듭 닿았습니다. $5 를 올리거나 단계를 나눈 뒤 재개하세요. 다음: $6" },
  { re: /^Plan failed: consecutive phase pauses cap reached \((\d+)\/(\d+)\) at phase (\S+)\. Next: ([\s\S]+)$/,
    ko: "연속 멈춤 상한($1/$2)에 닿아 계획이 실패했습니다 — 멈춘 단계: $3. 다음: $4" },
  { re: /^Plan failed: consecutive phase pauses cap reached\. Use \/plan-execute resume to continue, or \/plan-execute retry-phase <phaseId> to redo one phase\.$/,
    ko: "연속 멈춤 상한에 닿아 계획이 실패했습니다. /plan-execute resume 으로 이어 가거나, /plan-execute retry-phase <phaseId> 로 단계 하나를 다시 하세요." },
  { re: /^Plan paused: token budget exhausted \((\d+)\/(\d+) tokens, plan\.planTokenBudget\) — an explicit resume extends the budget, or raise plan\.planTokenBudget\. Next: ([\s\S]+)$/,
    ko: "계획 토큰 예산($1/$2 토큰, plan.planTokenBudget)을 다 써서 계획을 일시 중지했습니다 — 명시적 재개는 예산을 늘립니다. 또는 plan.planTokenBudget 을 올리세요. 다음: $3" },
  // 저장된 기록 · 옛 버전이 내는 짧은 형태.
  { re: /^Plan paused: token budget exhausted\.$/,
    ko: "계획 토큰 예산(plan.planTokenBudget)을 다 써서 계획을 일시 중지했습니다. /plan-execute resume 으로 재개하면 예산을 늘려 이어 갑니다." },
  { re: /^Plan token budget extended to (\d+) by an explicit resume \(tokensUsed (\d+) is preserved\)\.$/,
    ko: "명시적 재개로 계획 토큰 예산을 $1 로 늘렸습니다 (사용한 토큰 $2 은 그대로입니다)." },
  /*
   * 컨텍스트 저장소 (Plan 168 §12). 영어 원문은 `src/engine/contextStore/ContextStoreHost.ts` 가 만든다. 사유 문장(cause)은 아래
   * `CONTEXT_STORE_CAUSES` 가 옮긴다 — 사유 코드 · 상대 위치 · 숫자는 식별자라 그대로 둔다.
   */
  { re: /^context store unavailable — ([\s\S]+)\. The conversation continues as before\.$/,
    ko: (_all: string, cause: string) => `컨텍스트 저장소를 쓸 수 없습니다 — ${contextStoreCauseKo(cause)}. 대화는 기존 방식으로 계속됩니다.` },
  { re: /^context store opened \(schema v(\d+), generation (\d+)\)$/, ko: "컨텍스트 저장소를 열었습니다 (스키마 v$1, 세대 $2)" },
  { re: /^context store was damaged and has been restarted — the previous files were kept \(([^)]+)\)$/,
    ko: "저장소가 손상되어 새로 시작했습니다 — 이전 파일은 보관했습니다 ($1)" },
  { re: /^context store: this store was created at another path — records from that path are kept read-only and are not shown here$/,
    ko: "컨텍스트 저장소: 다른 경로에서 만들어진 저장소입니다 — 그 경로의 기록은 읽기 전용으로 두고 여기에는 보이지 않습니다" },
  { re: /^context store: the store is inside a OneDrive folder — sync clients can lock or upload the database; set contextStore\.directory to a local folder outside OneDrive$/,
    ko: "컨텍스트 저장소: OneDrive 폴더 안에 있습니다 — 동기화 프로그램이 데이터베이스를 잠그거나 올릴 수 있습니다. contextStore.directory 를 OneDrive 밖의 로컬 폴더로 지정하세요" },
  { re: /^original messages not kept — the originals of this compaction cannot be viewed again \((\d+) messages, ([a-z-]+)\)$/,
    ko: "원본 보관 실패 — 이번 압축의 원문은 다시 볼 수 없습니다 ($1개, $2)" },
  { re: /^context store ledger is behind by (\d+) messages for two or more runs$/,
    ko: "원장 지연 $1개 — 두 번 이상의 실행 동안 줄지 않았습니다" },
  { re: /^context store: ledger sync skipped \(([a-z-]+)\) — it will catch up on the next sync$/,
    ko: "컨텍스트 저장소: 원장 기록을 건너뛰었습니다 ($1) — 다음 기록에서 따라잡습니다" },
  // Plan 171 §9: 재개 스냅샷 · 저널 상태(영어 원문은 `ResumeSnapshotText.ts` · `ContextPreflight.ts`).
  { re: /^previous state loaded \(rules (\d+), tasks (\d+), open problems (\d+)\)$/,
    ko: "이전 상태를 불러왔습니다 (규칙 $1, 작업 $2, 미해결 문제 $3)" },
  { re: /^context store: the session journal could not record (\d+) events — the next resume summary may be incomplete$/,
    ko: "컨텍스트 저장소: 세션 저널이 이벤트 $1개를 기록하지 못했습니다 — 다음 재개 요약이 불완전할 수 있습니다" },
  { re: /^session journal: no checkpoint for this compaction \(journal-not-wired\)$/,
    ko: "세션 저널: 이번 압축의 체크포인트가 없습니다 (journal-not-wired)" },
  // Plan 172 §13: 블록 모드 강등 · 미커밋(영어 원문은 `BlockCompactor.ts`).
  { re: /^context store: the session journal is off — using the existing compaction instead of block mode$/,
    ko: "컨텍스트 저장소: 세션 저널이 꺼져 있습니다 — 블록 모드 대신 기존 압축을 씁니다" },
  { re: /^context store: (?:block mode is not available in the desktop app yet|this desktop session does not hold a run lease) \(desktop-lease-missing\) — using the existing compaction$/,
    ko: "컨텍스트 저장소: 이 데스크톱 대화의 실행 소유권이 없어 블록 모드를 적용하지 않았습니다 (desktop-lease-missing) — 기존 압축을 씁니다" },
  { re: /^context store: block mode skipped for this compaction \(([a-z-]+)\) — using the existing compaction$/,
    ko: "컨텍스트 저장소: 이번 압축은 블록 모드를 건너뜁니다 ($1) — 기존 압축을 씁니다" },
  { re: /^Context compaction not committed \(([a-z-]+)\): the original messages stay as they are\.$/,
    ko: "압축을 커밋하지 않았습니다 ($1): 원래 메시지는 그대로입니다." },
  { re: /^([\s\S]+) The view was saved but the block record is not confirmed yet; it is checked again the next time this conversation is opened\.$/,
    ko: (_all: string, head: string) => `${localizeRuntimeMessage(head, "ko")} 화면은 저장했지만 블록 기록은 아직 확정되지 않았습니다 — 이 대화를 다시 열 때 다시 확인합니다.` },
  // `/context-store status` · `doctor` 의 값 쪽(키는 식별자라 옮기지 않는다 — `formatDoctorReport` 와 같은 경계).
  { re: /^available \(sqlite ([^,]+), fts5(, trigram)?, node (\S+) (verified|supported-unverified)\)$/, ko: "사용 가능 (sqlite $1, fts5$2, node $3 $4)" },
  { re: /^unavailable \(([a-z-]+)\/([a-z-]+)\) - ([\s\S]+)$/,
    ko: (_all: string, reason: string, detail: string, cause: string) => `사용 불가 (${reason}/${detail}) - ${contextStoreCauseKo(cause)}` },
  { re: /^off - ([\s\S]+)$/, ko: (_all: string, cause: string) => `꺼짐 - ${contextStoreCauseKo(cause)}` },
];

/** 컨텍스트 저장소의 사유 문장(Plan 168 — `unavailableCause`). 모르는 문장은 원문 그대로. */
const CONTEXT_STORE_CAUSES: Array<{ re: RegExp; ko: string | ((...groups: string[]) => string) }> = [
  { re: /^this Node \(([^)]+)\) has no node:sqlite\. It works on Node 22\.16 or later \(measured on 24\.15\+\)$/,
    ko: "이 Node($1)에는 node:sqlite 가 없습니다. Node 22.16 이상(실측 24.15+)에서 동작합니다" },
  { re: /^this Node \(([^)]+)\) cannot run it\. It works on Node 22\.16 or later \(measured on 24\.15\+\)$/,
    ko: "이 Node($1)에서는 동작하지 않습니다. Node 22.16 이상(실측 24.15+)에서 동작합니다" },
  { re: /^it cannot be used in this VS Code extension host \(Node ([^)]+)\)$/, ko: "이 VS Code 확장 호스트(Node $1)에서는 사용할 수 없습니다" },
  { re: /^it cannot be used in this app runtime \(Node ([^)]+)\)$/, ko: "이 앱의 런타임(Node $1)에서는 사용할 수 없습니다" },
  { re: /^the SQLite in this runtime has no FTS5 — ([\s\S]+)$/,
    ko: (_all: string, hint: string) => `이 런타임의 SQLite 에는 FTS5 가 없습니다 — ${contextStoreCauseKo(hint)}` },
  { re: /^node:sqlite lacks a required capability \(([a-z-]+)\) — ([\s\S]+)$/,
    ko: (_all: string, code: string, hint: string) => `node:sqlite 에 필요한 기능이 없습니다 (${code}) — ${contextStoreCauseKo(hint)}` },
  { re: /^it is turned off \(contextStore\.enabled\)$/, ko: "꺼져 있습니다 (contextStore.enabled)" },
  { re: /^it is turned off for this worker run \(--context-store-disabled\)$/, ko: "이 작업자 실행에서는 꺼져 있습니다 (--context-store-disabled)" },
  { re: /^no workspace folder is open$/, ko: "열린 작업공간 폴더가 없습니다" },
  { re: /^the workspace is the home folder; open a project folder$/, ko: "작업공간이 홈 폴더입니다. 프로젝트 폴더를 여세요" },
  { re: /^the workspace is a drive or file-system root; open a project folder$/, ko: "작업공간이 드라이브 · 파일시스템 루트입니다. 프로젝트 폴더를 여세요" },
  { re: /^the store path is on a network file system \(([a-z-]+)\); set contextStore\.directory to a local disk$/,
    ko: "저장 경로가 네트워크 파일시스템에 있습니다 ($1). contextStore.directory 를 로컬 디스크로 지정하세요" },
  { re: /^the store folder links outside the workspace \(link-escape\)$/, ko: "저장 폴더가 작업공간 밖을 가리킵니다 (link-escape)" },
  { re: /^contextStore\.directory must be an absolute path \(directory-not-absolute\)$/, ko: "contextStore.directory 는 절대 경로여야 합니다 (directory-not-absolute)" },
  { re: /^the store folder holds a database this app did not create \(foreign-database\); move it away to start a new store$/,
    ko: "저장 폴더에 이 앱이 만들지 않은 데이터베이스가 있습니다 (foreign-database). 옮겨 두면 새 저장소를 시작합니다" },
  { re: /^the store database is tracked by git in this workspace \(tracked-by-git\); it is not opened$/,
    ko: "저장소 데이터베이스가 이 작업공간의 git 에 추적되고 있어 열지 않습니다 (tracked-by-git)" },
  { re: /^no store has been created in this workspace yet \(not-created-yet\); it is created on the first run$/,
    ko: "이 작업공간에는 아직 저장소가 없습니다 (not-created-yet). 첫 실행에서 만들어집니다" },
  { re: /^the store has an older schema; open it once with this version of Connect Code to upgrade it \(schema-older\)$/,
    ko: "저장소의 스키마가 오래된 판입니다. 이 판의 Connect Code 로 한 번 열면 올라갑니다 (schema-older)" },
  { re: /^the store could not be opened \(([a-z-]+)\); check antivirus real-time scanning, sync-folder exclusions and long paths$/,
    ko: "저장소를 열 수 없습니다 ($1). 백신 실시간 검사 제외 · 동기화 폴더 제외 · 긴 경로를 확인하세요" },
  { re: /^the store is busy \(store-busy\)$/, ko: "저장소가 사용 중입니다 (store-busy)" },
  { re: /^the disk is full \(disk-full\)$/, ko: "디스크가 가득 찼습니다 (disk-full)" },
  { re: /^the store reached contextStore\.maxTotalMiB \(quota-exceeded\)$/, ko: "저장소가 contextStore.maxTotalMiB 상한에 닿았습니다 (quota-exceeded)" },
  { re: /^the database is damaged and another process still has it open \(corrupt-writer-alive\)$/,
    ko: "데이터베이스가 손상됐고 다른 프로세스가 아직 열고 있습니다 (corrupt-writer-alive)" },
  { re: /^the database is damaged and could not be set aside \(corrupt-quarantine-failed\)$/,
    ko: "데이터베이스가 손상됐고 따로 옮겨 두지 못했습니다 (corrupt-quarantine-failed)" },
  { re: /^the store was created by a newer version of Connect Code \(schema-newer\)$/, ko: "더 새 판의 Connect Code 가 만든 저장소입니다 (schema-newer)" },
  { re: /^an unexpected error occurred \(unknown\)$/, ko: "예상하지 못한 오류가 났습니다 (unknown)" },
];

function contextStoreCauseKo(cause: string): string {
  for (const { re, ko } of CONTEXT_STORE_CAUSES) {
    if (re.test(cause)) return typeof ko === "string" ? cause.replace(re, ko) : cause.replace(re, ko as (substring: string, ...args: string[]) => string);
  }
  return cause;
}

/**
 * Localize a runtime status/recovery/error message. Only translates when the display language is
 * Korean (mirrors webviewI18nBundle, which treats any non-"ko" value as English). Unmatched messages
 * are returned unchanged.
 */
export function localizeRuntimeMessage(message: string, language: LanguageSetting | OutputLanguageSetting = "auto"): string {
  if (language !== "ko" || !message) return message;
  for (const { re, ko } of RULES) {
    if (re.test(message)) return typeof ko === "string" ? message.replace(re, ko) : message.replace(re, ko);
  }
  return message;
}
