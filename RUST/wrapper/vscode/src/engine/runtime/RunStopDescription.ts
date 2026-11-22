/**
 * 실행이 성공하지 못하고 끝났을 때 **사람이 읽을 설명** — Plan 147 (QA v45 BUG-007).
 *
 * ## 왜 여기로 옮겼나
 *
 * 이 판단은 원래 `desktop/src/agent/agentRunShared.ts` 에 있었고 **데스크톱만** 썼다.
 * 그래서 CLI 에서 모델이 빈 답을 주면 사용자가 보는 것이 이것뿐이었다(실측):
 *
 * ```text
 * [status] LLM turn diagnostic: stopReason=empty_response provider=openai-compat
 *          model=… inputTokens=0 outputTokens=0 recoveryAttempt=0/0 …
 * [done] stopReason=empty_response
 * ```
 *
 * 답도 없고 설명도 없다. 그런데 **이 파일 안에 이미 그 문장이 있었다** — "모델이 아무
 * 내용도 반환하지 않아 실행이 끝났습니다." 기능이 없었던 것이 아니라 **배선이 없었다.**
 * 같은 회차의 BUG-001(설정 검증이 데스크톱 화면에만 걸려 있던 것)과 같은 모양이다.
 *
 * 옮기기만 했다 — 내용은 바꾸지 않았다. 의존하는 것이 전부 `src/`(FailureKind, i18n)라
 * 처음부터 호스트 중립이었고, 위치만 한 호스트 폴더 안이었다.
 *
 * `agentRunShared.ts` 는 이 모듈을 다시 내보낸다. 데스크톱의 기존 import 를 그대로 두기
 * 위해서다 — 사본을 만들지 않으려고 옮기는 마당에 호출부를 흩뜨리면 뜻이 없다.
 */

import { isRunInterruptionMarker, RUN_INTERRUPTION_MARKER_PREFIX } from "../../providers/MessageAdapter.js";
import { extractHttpStatus, failureKindFromMessage, isRetryable, isTransportCut } from "./FailureKind.js";
import { parseBudgetExceeded } from "./PreSendBudgetGate.js";
import { localizeRuntimeMessage, type ResolvedLanguage } from "../../i18n/index.js";

/** A run that ended without finishing, described in words the user can act on. */
export interface RunStopDescription {
  /** Stable, greppable, and specific — never the catch-all RUNTIME_FAILED. */
  code: string;
  /** What happened. One sentence, no jargon, no stop-reason token. */
  message: string;
  /** What to do about it. Names the exact setting when one governs the limit. */
  hint?: string;
  /** True when simply asking again can get further. */
  retryable: boolean;
}

/**
 * `RuntimeStopReason` → a dedicated message.
 *
 * Measured defect (2026-08-10): a run hit its iteration budget and every
 * surface said "The requested operation could not be completed." — the code was
 * RUNTIME_FAILED and `publicErrorMessage` has no case for it, so a *limit the
 * user configured* was reported in the same words as an internal crash. The
 * user could neither tell that nothing was broken nor find the knob.
 *
 * These are the words the user reads, so they follow the surface's language
 * (Korean unless the caller passes `"en"` — BUG-038), and each one says what to do next rather than only what
 * happened. `final_answer` returns undefined — it is not a stop to explain.
 *
 * Unknown reasons also return undefined rather than a guessed sentence: the
 * caller then falls back to the generic path, which is honest about not
 * knowing. A wrong dedicated message is worse than a vague true one.
 */
/**
 * 다시 요청해도 **반드시 같은 결과**인 provider 실패들 (12회차 R12-1).
 *
 * `provider_error` 하나에 성격이 다른 두 실패가 묶여 있었다.
 *
 * ```text
 * 서버 미도달   기다렸다 다시 하면 될 수 있다        retryable
 * 설정 무효     몇 번을 다시 해도 똑같이 실패한다     설정을 고쳐야 한다
 * ```
 *
 * 실측(2026-08-24): 모델이 지정되지 않은 프로필로 보냈더니 화면이 "모델 서버와 통신하지
 * 못해 실행이 멈췄습니다 … 잠시 후 다시 요청하면 됩니다"라고 답했다. 실행 로그의
 * `durationMs: 0`이 판정한다 — **서버로 나간 적이 없다.** `OpenAICompatProvider.stream`이
 * 네트워크 이전에 던진다. 사용자가 받은 지시는 영원히 통하지 않는 것이었다.
 *
 * 이 문장은 사용자만 읽는 것이 아니다. `DesktopAgentRuntime`이 같은 문장을 다음 턴의 시스템
 * 메시지로 주입하므로, 틀린 진단은 모델의 다음 판단까지 오염시킨다.
 *
 * **모르는 원인은 건드리지 않는다.** 여기 없는 문구는 예전 그대로 일반 문장으로 간다 —
 * 이 파일의 머리말이 적은 "A wrong dedicated message is worse than a vague true one"이
 * 그대로 적용된다. 새 갈래는 확실한 것만 가져간다.
 */
const PROVIDER_CONFIG_FAILURES: Array<{ re: RegExp; clientErrorOnly?: boolean; what: string; fix: string; whatEn: string; fixEn: string }> = [
  {
    // OpenAICompatProvider / AnthropicProvider — 둘 다 네트워크 이전에 던진다.
    re: /requires a model/i,
    what: "이 프로필에 모델이 지정되지 않았습니다",
    fix: "설정 › Provider에서 모델을 고르세요.",
    whatEn: "this profile has no model selected",
    fixEn: "Choose a model in Settings › Providers.",
  },
  {
    // `providerErrorMessage`가 만드는 형태: "<provider> failed: 401 Unauthorized: …"
    re: /failed:\s*40[13]\b/,
    what: "endpoint가 인증을 거부했습니다 (401/403)",
    fix: "설정 › Provider에서 API 키를 확인하세요.",
    whatEn: "the endpoint rejected authentication (401/403)",
    fixEn: "Check the API key in Settings › Providers.",
  },
  {
    /*
     * 지정한 모델을 서버가 모른다 (20회차 R20-2).
     *
     * 위 첫 줄(`requires a model`)은 모델을 **지정하지 않은** 경우다. 지정한 모델이
     * **없어진** 경우 — 서버를 바꾸거나 모델 이름이 달라진 뒤 흔하다 — 는 어디에도
     * 없어서 포괄 갈래로 떨어졌고, 화면은 "모델 서버와 통신하지 못해 … 잠시 후 다시
     * 요청하면 됩니다"라고 말했다. 실측(20회차): 서버는 즉시
     * `404 Not Found: The model 'ghost-model' does not exist` 라고 정확히 답했다.
     * 통신은 됐고, 다시 요청해도 영원히 같은 결과다.
     *
     * 404 상태코드로 잡지 않는 이유: baseUrl 오타로 나는 404(`/v1` 누락 등)도 같은
     * 코드라서, 그때는 "모델 이름을 고치라"가 틀린 지시가 된다. 서버가 말한 **문구**로
     * 좁힌다 — 이 파일 머리말의 "확실한 것만 가져간다"가 그대로 적용된다.
     */
    // 이름 한 토큰만 — "model runner crashed: file not found" 같은 다른 오류를 옮겨 적지 않는다 (2026-11-04 QA BUG-023, 독립 검토 M5). 5xx 는 서버 고장이지 모델 없음이 아니다.
    // `\b`: remodel · data_model 은 모델이 아니다. 일반 명사(`model file` · `model config`)는 이름이 아니다. 맨 `model not found` 도 서버가 흔히 쓴다(2차 검토 L3 · L5).
    // 토큰 길이 상한: `model:` 반복에서 토큰이 끝까지 뻗었다가 시작마다 되돌아와 256KB 에 17초였다(L1).
    re: /\bmodel_not_found|\bmodel\s+not\s+found|\bmodel(?::\s*|\s+)(?!(?:file|config|configuration|path|directory|dir|weights|schema|metadata)\s)[\\'"`]*[\w./:-]{1,256}[\\'"`]*\s+(?:(?:was|is)\s+)?(?:does not exist|not found)|no such model|unknown model/i,
    clientErrorOnly: true,
    what: "이 프로필의 모델을 서버가 모릅니다",
    fix: "설정 › Provider에서 모델 이름을 확인하거나 '모델 찾기'로 다시 고르세요.",
    whatEn: "the server does not know this profile's model",
    fixEn: "Check the model name in Settings › Providers, or pick one again with 'Discover models'.",
  },
  {
    re: /unsupported provider engine/i,
    what: "이 프로필의 엔진 종류를 알 수 없습니다",
    fix: "설정 › Provider에서 엔진을 다시 고르세요.",
    whatEn: "this profile's engine type is not recognized",
    fixEn: "Choose the engine again in Settings › Providers.",
  },
  {
    re: /requires at least one candidate profile/i,
    what: "Smart Router에 후보 프로필이 하나도 없습니다",
    fix: "설정 › Provider에서 후보 프로필을 추가하거나 Smart Router를 끄세요.",
    whatEn: "Smart Router has no candidate profiles",
    fixEn: "Add candidate profiles in Settings › Providers, or turn Smart Router off.",
  },
];

/**
 * 서버가 **상태 코드로** 답했을 때 그 코드 (2026-11-04 QA BUG-023, 독립 검토 M4). `extractHttpStatus` 는 재시도 판정용이라 글 속의 아무 세 자리나 집는다 — "at position 404" 를
 * "서버가 거절 (HTTP 404)" 로 말하게 된다. 그래서 상태 코드가 놓이는 자리만 보고, 몸통을 못 읽은 오류는 뺀다.
 *
 * 맨 앞이나 `failed:` 바로 뒤의 4xx · 5xx 는 서버가 낸 상태다 — 본문에 parse 가 있어도 거절이고(`failed: 400 could not parse tool arguments`) 고장이다(2차 검토 R10 · L4).
 * 파싱 낱말 제외는 그 밖의 메시지(`failed: 200` · 상태 자리가 없는 글)에만 쓴다.
 */
function reportedHttpStatus(cause: string): string | undefined {
  const leading = /^\s*([45]\d\d)\b|failed:\s*([45]\d\d)\b/i.exec(cause);
  if (leading) return leading[1] ?? leading[2];
  if (/unexpected token|not valid json|invalid json|parse|at position/i.test(cause)) return undefined;
  return /(?:status(?:\s+code)?\s*(?::\s*)?|http\s*|error\s*:\s*)([45]\d\d)\b/i.exec(cause)?.[1];
}

export function describeRunStop(
  stopReason: string | undefined,
  /**
   * `toolRefusal`: 이 실행을 끝낸 마지막 도구 실패가 **사용자의 거부**였다 (30회차 R30-2).
   *
   * `cause` 로는 잡을 수 없다. 거부가 상한(`MAX_PERMISSION_DENIALS` = 3)에 닿았을 때만
   * 런타임이 치명 오류 문장을 내보내고, 실제 사용에서는 그 전에 **복구 예산**이 먼저
   * 떨어져 실행이 조용히 끝난다 — 그때 `fatalCause` 는 비어 있다(실측 2026-09-01:
   * 두 번 거부, 로그에 error 이벤트 없음). 그래서 신호를 따로 받는다.
   */
  context: { maxIterations?: number; cause?: string; toolRefusal?: boolean } = {},
  /**
   * 문장의 언어 (종합 QA 2026-10-17, BUG-038).
   *
   * 영어 UI 의 데스크톱에서 오류 카드가 한국어였다 — 이 함수가 한국어로만 말했고 언어를 받을 자리가 없었다. 기본값은
   * 종전 그대로 한국어다: 언어를 넘기지 않는 호출부(대화 기록 속 중단 표식 — 모델이 읽는 글이다)는 한 글자도 바뀌지 않는다.
   * 바뀌는 것은 말뿐이다 — `code` · `retryable` 은 언어와 무관하다.
   */
  language: ResolvedLanguage = "ko",
): RunStopDescription | undefined {
  const en = language === "en";
  switch (stopReason) {
    case "max_iterations": {
      const cap = context.maxIterations;
      if (en) {
        return {
          code: "RUN_MAX_ITERATIONS",
          message: cap
            ? `The run stopped after using all ${cap} iterations allowed for one request. Nothing is broken — it reached the limit.`
            : "The run stopped after using all the iterations allowed for one request. Nothing is broken — it reached the limit.",
          hint: "If work remains, ask it to \"continue\" and it will keep going. If this happens often, raise runtime.maxIterations in Settings › Agent.",
          retryable: true,
        };
      }
      return {
        code: "RUN_MAX_ITERATIONS",
        message: cap
          ? `한 번의 요청에 허용된 반복 ${cap}회를 모두 사용해 실행이 멈췄습니다. 고장이 아니라 한도에 도달한 것입니다.`
          : "한 번의 요청에 허용된 반복 횟수를 모두 사용해 실행이 멈췄습니다. 고장이 아니라 한도에 도달한 것입니다.",
        hint: "남은 작업이 있으면 \"이어서 진행해\"라고 요청하면 계속합니다. 자주 겪는다면 설정 › 에이전트의 runtime.maxIterations 값을 올리세요.",
        retryable: true,
      };
    }
    case "provider_error": {
      const config = context.cause
        ? PROVIDER_CONFIG_FAILURES.find((entry) => entry.re.test(context.cause!) && !(entry.clientErrorOnly && reportedHttpStatus(context.cause!)?.startsWith("5")))
        : undefined;
      if (config) {
        return {
          code: "RUN_PROVIDER_CONFIG",
          message: en
            ? `The request could not be sent because of the provider settings — ${config.whatEn}.`
            : `Provider 설정 때문에 요청을 보내지 못했습니다 — ${config.what}.`,
          hint: en
            ? `${config.fixEn} Until the setting is fixed, asking again gives the same result.`
            : `${config.fix} 설정을 고치기 전에는 다시 요청해도 같은 결과입니다.`,
          retryable: false,
        };
      }
      /*
       * 레이트리밋은 설정 문제가 아니다 (20회차 R20-2).
       *
       * 위 `PROVIDER_CONFIG_FAILURES`에 넣지 않는 이유가 분명하다 — 그 갈래는
       * `retryable: false`에 "설정을 고치기 전에는 같은 결과"라고 말하는데, 레이트리밋은
       * **기다리면 풀리는** 실패이고 고칠 설정도 없다. 두 조언이 정확히 반대다.
       *
       * 실측(20회차): 429에 대해 화면이 "모델 서버와 통신하지 못해 … 주소·모델 이름·API
       * 키를 확인하세요"라고 했다. 셋 다 문제가 아니었다 — 서버는 잘 답했고 "천천히
       * 보내라"고 말했을 뿐이다. (재시도 간격 자체는 서버가 준 `Retry-After`를 정확히
       * 지키고 있었다: 실측 2.013초.)
       */
      if (context.cause && /\b429\b|rate.?limit|too many requests/i.test(context.cause)) {
        return {
          code: "RUN_PROVIDER_RATE_LIMIT",
          message: en ? "The model server limited the request rate, so the run stopped." : "모델 서버가 요청 빈도를 제한해 실행이 멈췄습니다.",
          hint: en
            ? "There is nothing to fix in the settings. Wait a moment and ask again. If this happens often, run fewer tasks at the same time."
            : "설정을 고칠 것은 없습니다. 잠시 기다렸다 다시 요청하세요. 자주 겪는다면 동시에 도는 작업을 줄여 보세요.",
          retryable: true,
        };
      }
      /*
       * 재시도 가능 여부는 엔진에게 묻는다 (20회차 R20-3).
       *
       * 예전에는 이 값이 `stopReason`만 보고 늘 `true`였다. 그래서 엔진이 **재시도 불가**로
       * 분류하고 실제로 재시도하지도 않은 실패(없는 모델의 404 등)를 화면에서는 "잠시 후
       * 다시 요청하면 됩니다"라고 권했다 — 앱이 스스로 소용없다고 판정한 일을 사용자에게
       * 시킨 것이다.
       *
       * 새 통로를 만들지 않고 엔진과 **같은 함수**로 다시 판정한다. 셋 다 메시지에서
       * 파생되므로(`extractHttpStatus`도 메시지에서 뽑는다) 같은 입력에 같은 답이 나오고,
       * 두 곳의 판단이 갈릴 여지가 없다. 원인을 모를 때(`cause` 없음)는 예전대로 둔다 —
       * 모르는 것을 "재시도 불가"로 단정하면 될 일도 막는다.
       */
      const cause = context.cause;
      /*
       * 서버에 **닿지 못했다** — 주소를 말한다 (QA1029 T2, CLI-BUG-001).
       *
       * 실측: 연결 거부에 화면은 원문 `fetch failed` 와 "주소·모델 이름·API 키를 확인하세요" 를 말했다. 모델 이름과 키는 서버에
       * 닿아야 따질 수 있는 것이다. 이제 `ProviderFetch` 가 `not reachable at <origin> (<코드>)` 로 주소와 코드를 싣고, 엔진은 빠른
       * 재시도 2회 뒤 멈춘다(`RetryPolicy` `UNREACHABLE_MAX_ATTEMPTS`). 여기서는 그 주소를 그대로 보인다.
       */
      // `ProviderFetch` 가 만든 문장(메시지 맨 앞)만 — HTTP 오류 본문 속 같은 낱말은 서버가 답한 것이다(독립 검토 MEDIUM 2).
      const unreachable = cause ? /^Provider server not reachable at (\S+) \(([A-Z_]+)\)/.exec(cause) : null;
      if (unreachable) {
        const [, origin, code] = unreachable;
        return {
          // 코드는 종전 그대로다 — 데스크톱 Cowork 문구표(`cowork.runStop.<code>`)가 코드로 찾으므로 새 코드는 빈 칸이 된다.
          code: "RUN_PROVIDER_ERROR",
          message: en
            ? `Could not reach the model server at ${origin} (${code}), so the run stopped.`
            : `모델 서버 ${origin} 에 연결하지 못해 실행이 멈췄습니다 (${code}).`,
          hint: en
            ? "Check that the server is running and that the address and port in Settings › Providers are correct. The request was tried at most 3 times within a few seconds."
            : "서버가 켜져 있는지, 설정 › Provider 의 주소와 포트가 맞는지 확인하세요. 몇 초 안에 최대 3번 시도했습니다.",
          retryable: true,
        };
      }
      /*
       * 서버가 프롬프트를 읽던 중(prefill) 연결을 끊었다 (2026-10-16, GUI_Plan 53 §5).
       *
       * 실측(R5): 아래 일반 문장은 "주소·모델 이름·API 키를 확인하세요 … 같은 요청을 다시 보내면 같은 결과" 라고 했다.
       * 실제 원인은 대화 길이였고, 이제 런타임은 같은 대화의 다음 요청을 **줄여서** 보낸다 — 그러니 다시 보내는 것이
       * 맞는 행동이다. 이 문장은 다음 턴의 시스템 메시지로도 들어가므로 틀린 진단을 남기지 않는다.
       */
      if (cause && /closed connection before \[DONE\] marker \(backend may have aborted request during prefill\)/.test(cause)) {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: en ? "The model server closed the connection while reading the request." : "모델 서버가 요청을 읽던 중 연결을 끊었습니다.",
          hint: en
            ? "The conversation may have been too long for this server to process at once. Sending again in the same conversation sends the earlier part shortened. If the message you just sent is very long, split it up."
            : "대화가 이 서버가 한 번에 처리하기에 길었을 수 있습니다. 같은 대화에서 다시 보내면 앞 내용을 줄여서 보냅니다. 방금 보낸 글이 매우 길다면 나눠서 보내세요.",
          retryable: true,
        };
      }
      /*
       * 서버가 컨텍스트 초과로 거절했다 (2026-11-04 QA BUG-023). 종전에는 아래 "OpenAI 호환 형식이 아니어서" 로 떨어졌고, 진짜 원인은 "원인 자세히" 를 펼쳐야 보였다.
       * 형식은 멀쩡하다. 런타임은 같은 대화의 다음 요청을 줄여서 보내므로(`lastFailureKind`) 다시 보내는 것이 맞는 행동이다.
       */
      if (cause && extractHttpStatus(cause) !== undefined && failureKindFromMessage(cause, extractHttpStatus(cause)) === "context_overflow") {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: en ? "The conversation is too long for this model's context window, so the server refused the request." : "대화가 이 모델의 컨텍스트 창보다 길어 서버가 요청을 거절했습니다.",
          hint: en
            ? "Sending again in the same conversation sends the earlier part shortened. If the message you just sent is very long, split it up, or start a new conversation."
            : "같은 대화에서 다시 보내면 앞 내용을 줄여서 보냅니다. 방금 보낸 글이 매우 길다면 나눠서 보내거나 새 대화에서 시작하세요.",
          retryable: true,
        };
      }
      const retryable = cause
        ? isRetryable(failureKindFromMessage(cause, extractHttpStatus(cause)), cause, extractHttpStatus(cause))
        : true;
      /*
       * **닿지 못한 것**과 **답을 쓸 수 없는 것**은 다르다 (29회차 R29-2).
       *
       * 실측: 네 갈래를 일부러 고장 냈는데 머리말이 전부 같았다.
       *
       * ```text
       * 서버 미도달      모델 서버와 통신하지 못해 실행이 멈췄습니다.
       * 200 + SSE 아님   같은 문장                     ← 통신은 됐다
       * 500              같은 문장                     ← 서버가 답했다
       * 스트림 절단      같은 문장                     ← 절반까지 받았다
       * ```
       *
       * 뒤의 셋은 서버에 닿았고 답을 받았다. 못 받은 것은 **쓸 수 있는** 답이다.
       *
       * 이 문장은 사용자만 읽지 않는다 — `DesktopAgentRuntime` 이 같은 문장을 다음 턴의
       * 시스템 메시지로 주입하므로, 틀린 진단은 모델의 다음 판단까지 오염시킨다. 위
       * `PROVIDER_CONFIG_FAILURES` 와 레이트리밋을 가른 것과 같은 근거다(12회차 R12-1,
       * 20회차 R20-2).
       *
       * **모를 때는 종전 문장을 쓴다.** `cause` 가 없으면 닿았는지도 알 수 없고, 그때
       * "서버가 응답했다" 고 단정하면 없는 사실을 만든다.
       */
      const reached = cause !== undefined && (
        extractHttpStatus(cause) !== undefined
        // 연결이 서고 나서 끊기거나, 읽을 수 없는 몸통이 온 경우. 둘 다 서버가 답한 것이다.
        || isTransportCut(cause)
        || /unexpected token|not valid json|invalid json|parse/i.test(cause)
      );
      /*
       * "OpenAI 호환 형식이 아니어서" 는 몸통을 정말 읽지 못했을 때만 맞다 (2026-11-04 QA BUG-023). 서버가 HTTP 오류로 답했으면 형식은 멀쩡하고 요청이 거절된 것이다 —
       * 상태 코드만 있고 문구를 모르는 404 · 400 은 주소 · 모델 이름 · 요청 설정을 보라고 말한다.
       */
      const httpStatus = cause !== undefined ? reportedHttpStatus(cause) : undefined;
      if (reached && !retryable && httpStatus !== undefined) {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: en ? `The model server refused the request (HTTP ${httpStatus}), so the run stopped.` : `모델 서버가 요청을 거절해 실행이 멈췄습니다 (HTTP ${httpStatus}).`,
          hint: en
            ? "Check the address, model name, and request settings in Settings › Providers. 'Show details' has the server's own message. Sending the same request again gives the same result."
            : "설정 › Provider 의 주소 · 모델 이름 · 요청 설정을 확인하세요. 서버가 한 말은 \"원인 자세히\" 에 있습니다. 같은 요청을 그대로 다시 보내면 같은 결과가 나옵니다.",
          retryable,
        };
      }
      if (reached && en) {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: "The model server responded, but the response could not be used, so the run stopped.",
          hint: retryable
            ? "The server returned an error or the response was cut off midway. Asking again in a moment may work."
            : "The response was not in OpenAI-compatible format and could not be read. Check that the server answers /v1/chat/completions with streaming. Sending the same request again gives the same result.",
          retryable,
        };
      }
      if (reached) {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: "모델 서버가 응답했지만 그 응답을 쓸 수 없어 실행이 멈췄습니다.",
          hint: retryable
            ? "서버가 오류를 돌려줬거나 응답이 중간에 끊겼습니다. 잠시 후 다시 요청하면 될 수 있습니다."
            : "응답이 OpenAI 호환 형식이 아니어서 읽지 못했습니다. 서버가 /v1/chat/completions 를 스트리밍으로 답하는지 확인하세요. 같은 요청을 그대로 다시 보내면 같은 결과가 나옵니다.",
          retryable,
        };
      }
      if (en) {
        return {
          code: "RUN_PROVIDER_ERROR",
          message: "The run stopped because it could not communicate with the model server.",
          hint: retryable
            ? "Check the address, model name, and API key in Settings › Providers. If the server is up, asking again in a moment should work."
            : "Check the address, model name, and API key in Settings › Providers. Sending the same request again gives the same result.",
          retryable,
        };
      }
      return {
        code: "RUN_PROVIDER_ERROR",
        message: "모델 서버와 통신하지 못해 실행이 멈췄습니다.",
        hint: retryable
          ? "설정 › Provider에서 주소·모델 이름·API 키를 확인하세요. 서버가 살아 있다면 잠시 후 다시 요청하면 됩니다."
          : "설정 › Provider에서 주소·모델 이름·API 키를 확인하세요. 같은 요청을 그대로 다시 보내면 같은 결과가 나옵니다.",
        retryable,
      };
    }
    case "tool_error":
      /*
       * 루프 가드로 멈춘 것은 **도구가 실패한 것이 아니다** (22회차 R22-4).
       *
       * `ConversationRuntime`은 두 종류의 루프 중단을 모두 `stopReason: "tool_error"`로
       * 잡는다(같은 입력 반복 · 한 실행에서 같은 이름 과다 호출). 그래서 아래의 고정
       * 안내가 붙었는데, 그 안내는 "바로 위 도구 카드에 실패한 호출과 사유가 있습니다"
       * 라고 말한다.
       *
       * 실측(22회차): bash가 네 번 불렸고 **네 번 다 `exitCode: 0`** 이었다. 화면은
       *
       *   ✅ bash 완료   {"command":"echo hello","exitCode":0,"stdout":"hello"}
       *   ⚠ 도구 실행이 실패해 더 진행하지 못했습니다.
       *     바로 위 도구 카드에 실패한 호출과 사유가 있습니다.
       *
       * 였다. 사용자를 초록색 성공 카드로 보내 놓고 거기서 실패를 찾으라고 한 것이다.
       * 진짜 사유는 이 카드 자신의 접힌 `원인 자세히` 안에 있었다.
       *
       * `cause`는 이미 손에 있다(바로 위 429 갈래가 같은 값을 쓴다). 영어 원문으로
       * 판별하는 것도 그 갈래와 같다 — `detail`은 `localizeRuntimeMessage`가 따로 옮긴다.
       */
      /*
       * 도구별 호출 한도에 닿은 것은 **되풀이가 아니다** (종합 QA 2026-10-17, A9).
       *
       * 아래 루프 갈래의 정규식(`prevent a loop.`)이 이 문장도 잡아서, 매번 다른 파일을 읽다 `runtime.maxFileReadsPerRun` 에
       * 닿은 실행을 "같은 도구 호출이 되풀이돼" 라고 했다. 멈춘 이유는 사용자가 정할 수 있는 한도이고, 런타임은 어느 설정을
       * 올리면 되는지까지 원문에 적는다(Plan 159 ②). 그래서 루프 갈래보다 **먼저** 본다.
       */
      // plan-execute 라운드에서 센 수는 "in this phase" 다 (2026-10-21) — 이 갈래가 놓치면 아래 루프 갈래가 "되풀이" 로 잘못 말한다.
      const limitHit = context.cause?.match(/Tool "([^"]+)" called (\d+) times in (one run|this phase) \(limit (\d+)\); stopping to prevent a loop\. Raise (\S+) to allow more\./);
      if (limitHit) {
        const [, toolName, , scope, limit, settingKey] = limitHit;
        const inPhase = scope === "this phase";
        return {
          code: "RUN_TOOL_CALL_LIMIT",
          message: en
            ? `The run stopped after reaching the limit of ${limit} calls to the ${toolName} tool in ${inPhase ? "this phase" : "one run"}. Nothing is broken — it reached the limit.`
            : `${inPhase ? "한 단계에서" : "한 번의 실행에서"} ${toolName} 도구를 부를 수 있는 한도 ${limit}회에 닿아 실행을 멈췄습니다. 고장이 아니라 한도에 도달한 것입니다.`,
          // 단계(plan-execute)에서 멈춘 것은 계획 재개가 이어 간다 — 재개는 새 라운드라 수를 새로 센다 (2026-10-21, 검토 HIGH-1).
          hint: inPhase
            ? (en
              ? `No tool failed. If work remains, resume the plan (/plan-execute resume) and the phase continues with a fresh count. If this happens often, raise ${settingKey} in Settings › Agent.`
              : `도구가 실패한 것이 아닙니다. 남은 작업이 있으면 계획을 재개(/plan-execute resume)하면 단계가 수를 새로 세며 이어 갑니다. 자주 겪는다면 설정 › 에이전트의 ${settingKey} 값을 올리세요.`)
            : en
            ? `No tool failed. If work remains, ask it to "continue" and it will keep going. If this happens often, raise ${settingKey} in Settings › Agent.`
            : `도구가 실패한 것이 아닙니다. 남은 작업이 있으면 "이어서 진행해"라고 요청하면 계속합니다. 자주 겪는다면 설정 › 에이전트의 ${settingKey} 값을 올리세요.`,
          retryable: true,
        };
      }
      /*
       * test/build 실패 상한 (2026-10-30, 사용자 보고). 이것은 진짜 실패다 — 시험 · 빌드가 거듭 실패했다. 다만 "바로 위 도구 카드" 의
       * 실패 하나가 아니라 **실패의 누적**이 원인이라는 것, 그리고 무엇을 하면 되는지(실패를 검토해 고친 뒤 이어서)를 말한다.
       */
      if (context.cause && /^Test\/build failures reached the limit: /.test(context.cause)) {
        return {
          code: "RUN_TEST_BUILD_LIMIT",
          message: en
            ? "The run stopped because test/build commands kept failing and reached the failure limit."
            : "시험 · 빌드 명령이 거듭 실패해 실패 상한에 닿아 실행을 멈췄습니다.",
          hint: en
            ? "Review the failing tests or build errors (the latest is in the tool card above), fix them, then ask it to continue. A passing run after an edit resets the count; the per-phase total does not reset."
            : "실패한 시험이나 빌드 오류를 검토해(가장 최근 것은 바로 위 도구 카드에 있습니다) 고친 뒤 이어서 진행해 달라고 요청하세요. 편집 뒤 통과하면 수가 0 으로 돌아가지만, 단계 전체의 수는 돌아가지 않습니다.",
          retryable: true,
        };
      }
      /*
       * 응답 반복 감지로 멈춘 것은 **도구가 실패한 것이 아니다** (종합 QA 2026-10-17, P-3).
       *
       * W-01(한 스트림 안에서 같은 서두가 되풀이)과 R-01(응답마다 같은 서두)은 도구를 부르지도 않은 정지인데, 여기 갈래가 없어
       * 맨 아래 "도구 실행이 실패해 더 진행하지 못했습니다 — 바로 위 도구 카드에 …" 로 떨어졌다. 카드에는 아무 도구도 없었다.
       */
      if (context.cause && /^(?:Response text loop detected within iteration|Agent response loop: the same text preamble)/.test(context.cause)) {
        return {
          code: "RUN_RESPONSE_LOOP",
          message: en ? "The run stopped because the model's response kept repeating the same text." : "모델의 응답이 같은 글을 반복해 실행을 멈췄습니다.",
          hint: en
            ? "No tool failed — the run was stopped automatically to keep the output from growing endlessly. Split the request into smaller parts or state the conditions more specifically and send it again. If it repeats, try another model."
            : "도구가 실패한 것이 아닙니다 — 출력이 끝없이 늘어나는 것을 막으려고 자동으로 중단했습니다. 요청을 더 작게 나누거나 조건을 구체적으로 적어 다시 보내세요. 반복되면 다른 모델을 시도해 보세요.",
          retryable: true,
        };
      }
      // 같은 부류 (P-3 swept): 도구를 불러야 하는 단계에서 모델이 글만 길게 이어 썼다. 이것도 도구 실패가 아니다.
      if (context.cause && /^Forced tool-choice iteration produced \d+ characters of text without calling a tool\./.test(context.cause)) {
        return {
          code: "RUN_RUNAWAY_OUTPUT",
          message: en
            ? "The run stopped because, at a step that needed a tool call, the model kept writing text instead of calling a tool."
            : "도구를 불러야 하는 단계에서 모델이 도구 대신 글만 길게 이어 써 실행을 멈췄습니다.",
          hint: en
            ? "The model server may not honor forced tool calls. Try again, and if it repeats, try another model that supports tool calling."
            : "모델 서버가 도구 호출 강제를 따르지 않는 것일 수 있습니다. 다시 요청해 보고, 반복되면 도구 호출을 지원하는 다른 모델을 시도해 보세요.",
          retryable: true,
        };
      }
      if (context.cause && /stopping to (?:avoid a tool|prevent a) loop\./i.test(context.cause)) {
        return {
          code: "RUN_TOOL_LOOP",
          message: en ? "The run stopped because the same tool call kept repeating." : "같은 도구 호출이 되풀이돼 실행을 멈췄습니다.",
          hint: en
            ? "No tool failed — the same request kept repeating, so the run was stopped automatically. Which attempt it stopped at is under \"Show cause\" below. Split the request into smaller parts or state the conditions more specifically and send it again."
            : "도구가 실패한 것이 아닙니다 — 같은 요청이 반복돼 자동으로 중단했습니다. 몇 번째에서 멈췄는지는 아래 \"원인 자세히\"에 있습니다. 요청을 더 작게 나누거나 조건을 구체적으로 적어 다시 보내세요.",
          retryable: true,
        };
      }
      /*
       * 사용자가 **거부한 것**은 도구가 실패한 것이 아니다 (30회차 R30-2).
       *
       * `ConversationRuntime` 은 권한 거부가 상한에 닿았을 때도 `stopReason: "tool_error"`
       * 로 접는다. 그래서 아래의 고정 안내가 붙었는데, 그 안내는 "경로나 권한 문제라면
       * 고친 뒤 다시 요청하세요" 라고 말하고 **[다시 시도]** 를 띄운다.
       *
       * 실측(30회차, 2026-09-01): `rm -rf ./src` 를 두 번 거부하자 화면이
       *
       *   ⚠ 도구 실행이 실패해 더 진행하지 못했습니다.
       *     경로나 권한 문제라면 고친 뒤 다시 요청하세요.   [다시 시도]
       *
       * 였다. 도구는 실패하지 않았다 — 실행되지 않았다. 고칠 문제도 없다. 그리고 바로 그
       * 실행을 접은 엔진 자신이 이렇게 적고 있었다:
       *
       *   "A refusal is a decision, not a tool failure - retrying will not change it."
       *
       * 앱이 스스로 소용없다고 판정한 일을 사용자에게 권한 것이다. 20회차 R20-3 이
       * provider 쪽에서 없앤 형태가 도구 쪽에 남아 있었다.
       *
       * `retryable: false` 가 [다시 시도] 를 지운다. `편집해서 다시` 는 남는다 — 재시도할
       * 수 없는 실패에도 보이도록 이미 정해 둔 것이고(ErrorCard 주석), 요청을 고쳐 다시
       * 보내는 것이 여기서 실제로 할 수 있는 일이다.
       */
      const refusedByLimit = context.cause !== undefined
        && /permission was refused .* times in this run/i.test(context.cause);
      if (refusedByLimit || context.toolRefusal === true) {
        return {
          code: "RUN_PERMISSION_REFUSED",
          message: en ? "The run stopped because permission was denied." : "권한을 거부해 실행을 멈췄습니다.",
          hint: en
            ? "No tool failed — this was a decision not to perform the requested action. Sending the same request again shows the same approval prompt. To allow it, ask again and approve; for a different approach, revise the request."
            : "도구가 실패한 것이 아닙니다 — 요청한 동작을 하지 않기로 한 결정입니다. 같은 요청을 그대로 다시 보내면 같은 승인 창이 다시 뜹니다. 허용하려면 다시 요청한 뒤 승인하고, 다른 방법을 원하면 요청을 고쳐 보내세요.",
          retryable: false,
        };
      }
      return {
        code: "RUN_TOOL_ERROR",
        message: en ? "A tool failed, so the run could not continue." : "도구 실행이 실패해 더 진행하지 못했습니다.",
        hint: en
          ? "The failed call and its reason are in the tool card just above. If it is a path or permission problem, fix it and ask again."
          : "바로 위 도구 카드에 실패한 호출과 사유가 있습니다. 경로나 권한 문제라면 고친 뒤 다시 요청하세요.",
        retryable: true,
      };
    case "empty_response":
      return {
        code: "RUN_EMPTY_RESPONSE",
        message: en ? "The run ended because the model returned nothing." : "모델이 아무 내용도 반환하지 않아 실행이 끝났습니다.",
        hint: en
          ? "Send the same request again, or split it into smaller parts. If it repeats, try another model."
          : "같은 요청을 다시 보내거나, 요청을 더 작은 단위로 나눠 보내세요. 반복되면 다른 모델을 시도해 보세요.",
        retryable: true,
      };
    case "incomplete":
      return {
        code: "RUN_INCOMPLETE",
        message: en ? "The model's response was cut off at the output length limit." : "모델 응답이 출력 길이 한도에 걸려 도중에 잘렸습니다.",
        hint: en
          ? "Ask it to \"continue\" and it will keep writing. If it repeats, raise generation.maxOutputTokens in Settings › Model & generation."
          : "\"이어서\"라고 요청하면 이어서 작성합니다. 반복되면 설정 › 모델·생성의 generation.maxOutputTokens를 늘리세요.",
        retryable: true,
      };
    case "awaiting_permission":
      return {
        code: "RUN_AWAITING_PERMISSION",
        message: en ? "The run stopped because the approval request timed out." : "권한 승인을 기다리다 시간이 초과되어 실행이 멈췄습니다.",
        hint: en
          ? "Approval requests expire if not answered within 5 minutes. Asking again shows the approval prompt again."
          : "승인 요청은 5분 안에 응답하지 않으면 만료됩니다. 다시 요청하면 승인 창이 다시 나타납니다.",
        retryable: true,
      };
    case "awaiting_input":
      /*
       * 기다리다 만료된 것과, **애초에 기다릴 수 없던 것**은 다르다 (58회차 R58-D).
       *
       * 예약 실행에는 답할 사람이 없다. 여기에 "5분 안에 답하지 않으면 만료됩니다" 를
       * 쓰면, 자리에 없던 것이 사용자의 잘못처럼 읽히고 "다시 요청하세요" 는 같은 결말로
       * 데려간다. 고쳐야 할 것은 응답 속도가 아니라 **목표**다 — 사람의 결정을 요구하지
       * 않도록 목표를 적거나, 그 작업만 직접 실행해야 한다.
       */
      if (context.cause !== undefined && /\bQUESTION_UNATTENDED\b/.test(context.cause)) {
        return {
          code: "RUN_UNATTENDED_QUESTION",
          message: en
            ? "During a scheduled run, the agent needed to ask a person something, so it stopped."
            : "예약 실행 중 에이전트가 사람에게 물어야 할 것이 생겨 멈췄습니다.",
          hint: en
            ? "A scheduled run happens when no one is around, so it cannot answer questions. What it wanted to ask is kept in the question card above — state the task's goal specifically so no decision is needed, or run this task yourself."
            : "예약은 사람이 없는 시각에 도는 실행이라 질문에 답할 수 없습니다. 무엇을 물으려 했는지는 위 질문 카드에 남아 있습니다 — 결정이 필요 없도록 작업의 목표를 구체적으로 적거나, 이 작업은 직접 실행해 주세요.",
          retryable: false,
        };
      }
      return {
        code: "RUN_AWAITING_INPUT",
        message: en ? "The run stopped because the question timed out waiting for an answer." : "질문에 대한 답을 기다리다 시간이 초과되어 실행이 멈췄습니다.",
        hint: en
          ? "Question cards expire if not answered within 5 minutes. Asking again shows the question again."
          : "질문 카드는 5분 안에 답하지 않으면 만료됩니다. 다시 요청하면 질문이 다시 나타납니다.",
        retryable: true,
      };
    case "steered":
      return {
        code: "RUN_STEERED",
        message: en ? "A new instruction arrived during the run, so the previous run ended." : "실행 중 새 지시가 들어와 이전 실행을 끝냈습니다.",
        hint: en ? "The new instruction is handled in the following run." : "새 지시는 이어지는 실행에서 처리됩니다.",
        retryable: false,
      };
    case "paused":
      return {
        code: "RUN_PAUSED",
        message: en ? "The run ended in a paused state." : "실행이 일시 중지된 상태로 끝났습니다.",
        hint: en ? "Ask again to continue." : "이어서 진행하려면 다시 요청하세요.",
        retryable: true,
      };
    case "context_budget_exceeded": {
      /*
       * 송신 전 예산 게이트가 보내지 않았다 (Plan 167 F-03). 서버 문제도 일시 장애도 아니다 — 같은 대화를 그대로 다시 보내면 같은
       * 판정이 나므로 `retryable: false`. 숫자는 런타임 원인 문장(`formatBudgetExceeded`)에서만 읽는다 — 없으면 숫자 없이 말한다.
       * 근거가 추정뿐(보정 표본 0 · 서버 계수 없음)이면 그렇다고 적는다 — 잰 값처럼 말하면 사용자가 판정을 의심할 길이 없다.
       */
      const parsed = parseBudgetExceeded(context.cause);
      const n = (value: number) => value.toLocaleString("en-US");
      const estimateOnly = parsed?.basis === "estimate-only";
      /*
       * 창의 출처 (보안 리뷰 M-1 · M-7): 학습 창 · 서버 보고 창은 작업공간 캐시 파일에서 온다 — 저장소가 그 파일을 실어 올 수 있으므로
       * 어느 파일인지 말해 사용자가 의심하고 지울 수 있게 한다. 출처가 없는(종전 형식) 원인 문장이면 말하지 않는다.
       */
      const source = parsed?.windowSource;
      const sourceEn = source === "adaptive-learned" ? " The window size was learned from an earlier overflow error and cached in .connect-code/context-windows.json — delete that file if the size looks wrong."
        : source === "server-reported" ? " The window size was reported by the server and cached in .connect-code/server-capabilities.json — delete that file if the size looks wrong."
        : source === "profile-declared" || source === "profile-model-declared" ? " The window size comes from the profile's declared context window."
        : source === "configured-ceiling" ? " The window size comes from the contextWindow.maxTokens setting."
        : "";
      const sourceKo = source === "adaptive-learned" ? " 창 크기는 이전 초과 오류에서 학습해 .connect-code/context-windows.json 에 저장된 값입니다 — 크기가 틀려 보이면 그 파일을 지우세요."
        : source === "server-reported" ? " 창 크기는 서버가 알려 .connect-code/server-capabilities.json 에 저장된 값입니다 — 크기가 틀려 보이면 그 파일을 지우세요."
        : source === "profile-declared" || source === "profile-model-declared" ? " 창 크기는 프로필에 선언한 컨텍스트 창입니다."
        : source === "configured-ceiling" ? " 창 크기는 설정 contextWindow.maxTokens 값입니다."
        : "";
      if (en) {
        return {
          code: "CONTEXT_BUDGET_EXCEEDED",
          message: parsed
            ? `The request was not sent: even its lower-bound size (${n(parsed.promptLower)} tokens) plus the minimum answer room (${n(parsed.answerMin)}) does not fit the model's ${n(parsed.window)}-token context window.${estimateOnly ? " This size is an estimate only — no server token count or calibration samples were available." : ""}${sourceEn}`
            : "The request was not sent because it does not fit the model's context window, even after compaction.",
          hint: "Shrink the conversation with /compact, start a new conversation, or remove attachments and pasted text. A model with a larger window, the profile's window size, or generation.maxOutputTokens may also help. If you believe this check is wrong, set contextWindow.preSendGate to \"warn\" to send anyway (a server refusal is then recovered as before).",
          retryable: false,
        };
      }
      return {
        code: "CONTEXT_BUDGET_EXCEEDED",
        message: parsed
          ? `요청을 보내지 않았습니다 — 입력이 적어도 ${n(parsed.promptLower)} 토큰이라 최소 답 공간(${n(parsed.answerMin)})을 더하면 모델의 컨텍스트 창 ${n(parsed.window)} 토큰을 넘습니다.${estimateOnly ? " 이 크기는 서버 계수나 보정 표본 없이 추정만으로 정했습니다." : ""}${sourceKo}`
          : "압축한 뒤에도 요청이 모델의 컨텍스트 창에 들어가지 않아 보내지 않았습니다.",
        hint: "/compact 로 앞 대화를 줄이거나, 새 대화로 시작하거나, 첨부·붙여 넣은 글을 줄이세요. 더 큰 창의 모델, 프로필의 창 크기, generation.maxOutputTokens 도 확인하세요. 판정이 틀렸다고 보면 설정 contextWindow.preSendGate 를 \"warn\" 으로 두면 그대로 보냅니다(서버가 거절하면 기존 복구가 받습니다).",
        retryable: false,
      };
    }
    case "aborted":
      return {
        code: "RUN_CANCELLED",
        message: en ? "The run was stopped." : "실행이 중단되었습니다.",
        retryable: true,
      };
    default:
      return undefined;
  }
}

/**
 * 끝나지 못한 실행 뒤에 대화 기록에 경계를 남긴다 (2026-11-04 QA BUG-014).
 *
 * 실패 · 중지한 실행의 user 턴 뒤에는 assistant 턴이 없다. 전송 어댑터는 연속 user 턴을 합치므로 다음 메시지가 `"ERR 500 시험\n\nRECOVER after 500"` 처럼 앞 요청과 경계 없이
 * 모델로 갔고, 모델은 사용자가 멈춘 지시까지 다시 받았다. 데스크톱이 이미 쓰는 표식(`RUN_INTERRUPTION_MARKER_PREFIX` — 어댑터가 그 자리의 user 글로 보낸다)을 CLI · VS Code 도
 * 남긴다. 문맥은 지우지 않는다. 자동 이어가기처럼 곧바로 다음 실행이 도는 경우에는 호출하지 않는다 — 호출하는 쪽이 판단한다. 같은 표식을 두 번 쌓지 않는다.
 */
export function appendRunInterruptionMarker(
  session: { messages: Array<{ role: string; content: unknown }> },
  outcome: { cancelled: boolean; redirected?: boolean; reason?: string },
): void {
  const last = session.messages[session.messages.length - 1];
  if (last?.role === "system" && isRunInterruptionMarker(last.content)) return;
  const dontRerun = "사용자가 다시 요구하지 않으면 그 요청을 다시 실행하지 마십시오.";
  // 사유가 문장으로 오면 아래 문장의 마침표와 겹친다 (독립 검토 B LOW-7). 정규식 없이 끝의 마침표만 뗀다.
  let reason = outcome.reason?.trimEnd();
  while (reason?.endsWith(".")) reason = reason.slice(0, -1);
  const content = outcome.redirected
    ? `${RUN_INTERRUPTION_MARKER_PREFIX}은 사용자가 새 지시로 전환하여 중단되었습니다. 중단된 작업을 이어가지 말고 다음 지시를 수행하십시오.`
    : outcome.cancelled
      ? `${RUN_INTERRUPTION_MARKER_PREFIX}이 사용자에 의해 중단되었습니다. 마지막 응답은 불완전할 수 있습니다. ${dontRerun}`
      : `${RUN_INTERRUPTION_MARKER_PREFIX}이 완료되지 못하고 중단되었습니다${reason ? ` — ${reason}` : ""}. 마지막 응답은 불완전할 수 있으며, 실제로 수행되지 않은 작업을 완료된 것으로 보고하지 마십시오. ${dontRerun}`;
  session.messages.push({ role: "system", content });
}
