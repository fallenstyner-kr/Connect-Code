import type { RuntimeEvent, RuntimeSummary } from "../engine/runtime/MessageTypes.js";
import type { RuntimeQueueEvent } from "../engine/runtime/RuntimeController.js";
import type { SlashCommandResult } from "../ui/slashCommands/SlashCommandRegistry.js";
import type { LanguageSetting } from "../config/schema.js";
import { localizeRuntimeMessage, resolveLanguageSetting, type ResolvedLanguage } from "../i18n/index.js";
import { describeRunStopForCli as describeRunStop } from "./cliHints.js";
import { sanitizeForTerminal, tsafe } from "./terminalSafeText.js";

/** How many lines of a failed command's output the terminal shows before the model's own reading of it. */
const TOOL_ERROR_BODY_LINES = 8;

/**
 * Make a failed tool readable on the terminal.
 *
 * A tool failure's `message` is `JSON.stringify(result.content)` (`ToolExecutor.toolResultMessage`).
 * For `bash` that object also carries Node's own `Command failed: powershell.exe … -EncodedCommand
 * <base64>` string, which repeats the whole stderr a second time — so a failing `npm test` printed
 * ~2KB of JSON with a base64 blob in the middle and the same 25 stderr lines twice, while a
 * *successful* command printed one line. The output was least readable exactly when the user most
 * needed to read it.
 *
 * Display only. The model still receives the untouched object (the `tool` message is built from
 * `result.result`, not from this string), so nothing about recovery behaviour changes.
 *
 * Anything that is not a recognisably shell-shaped payload — including a message that was truncated
 * mid-JSON by `truncateHeadTail` — is returned exactly as it arrived.
 */
function formatToolErrorMessage(message: string): string {
  if (!message.startsWith("{")) return message;
  let parsed: unknown;
  try {
    parsed = JSON.parse(message);
  } catch {
    return message;
  }
  if (!parsed || typeof parsed !== "object") return message;
  const payload = parsed as { command?: unknown; exitCode?: unknown; stderr?: unknown; stdout?: unknown; error?: unknown; timedOut?: unknown };
  if (typeof payload.command !== "string") return message;
  const exit = typeof payload.exitCode === "number" ? `exit ${payload.exitCode}` : "failed";
  const head = `${exit}${payload.timedOut === true ? " (timed out)" : ""} — ${payload.command}`;
  const body = firstNonEmpty([
    typeof payload.stderr === "string" ? payload.stderr : "",
    typeof payload.error === "string" ? stripEncodedCommand(payload.error) : "",
    typeof payload.stdout === "string" ? payload.stdout : "",
  ]);
  const lines = body.split(/\r?\n/).map((line) => line.trimEnd()).filter((line) => line.trim().length > 0);
  const shown = lines.slice(0, TOOL_ERROR_BODY_LINES);
  const more = lines.length > shown.length ? [`  … ${lines.length - shown.length} more line(s)`] : [];
  return [head, ...shown.map((line) => `  ${line}`), ...more].join("\n");
}

/**
 * Drop the wrapper we generated ourselves.
 *
 * The `-EncodedCommand <base64>` argument is this runtime's own PowerShell wrapping of the user's
 * command, which is already printed in full on the line above. It is unreadable, it is long, and it
 * is not evidence about the failure.
 */
function stripEncodedCommand(text: string): string {
  return text.replace(/-EncodedCommand\s+[A-Za-z0-9+/=]+/g, "-EncodedCommand <…>");
}

/**
 * Plan 169 §9: ` [stored art_…]` when the tool output gate kept the original. Only the structured field
 * (`gate.original.artifactId`, `stored: true`) counts — never an `art_…` string inside the output.
 * Exported for tests.
 */
export function storedArtifactSuffix(result: unknown): string {
  const gate = result && typeof result === "object" ? (result as { gate?: { original?: { stored?: unknown; artifactId?: unknown } } }).gate : undefined;
  const original = gate && typeof gate === "object" ? gate.original : undefined;
  if (!original || original.stored !== true || typeof original.artifactId !== "string" || !/^art_[0-9a-z]{9}_[0-9a-f]{8}$/.test(original.artifactId)) return "";
  return ` [stored ${original.artifactId}]`;
}

function firstNonEmpty(candidates: string[]): string {
  for (const candidate of candidates) {
    if (candidate.trim().length > 0) return candidate;
  }
  return "";
}

export class TtyRenderer {
  /** Tracks which updateKey is currently on the last partial line (no newline yet). */
  private activeUpdateKey: string | undefined = undefined;
  /** Last plan state printed (`planId:status:updateRevision`), so one pause prints once (9회차 B-3). */
  private lastPlanState: string | undefined = undefined;

  // Localize runtime status/recovery/error text when the display language is Korean.
  /**
   * The language this renderer prints in, already resolved.
   *
   * `auto`를 여기서 푼다 (10회차 R10-3). 그 전에는 설정값을 그대로 `localizeRuntimeMessage`에
   * 넘겼고, 그 함수는 `"ko"`가 아닌 값을 전부 영어로 읽으므로 **`auto`는 언제나 영어**였다.
   * 확장만 고치면 같은 결함이 CLI에 그대로 남는다 — AGENTS.md 9절이 "한쪽만 고친 결함"으로
   * 적은 형태다.
   *
   * 호스트 로캘은 `Intl`에서 얻는다. Node가 ICU로 정착시킨 값이라 `LANG`/`LC_ALL`과 Windows의
   * 사용자 로캘을 모두 거쳐 나온 하나의 답이고, 그 셋을 여기서 다시 우선순위 매길 이유가 없다.
   */
  private readonly language: ResolvedLanguage;
  /** QA v46 BUG-003: 마지막 오류의 **번역 전** 원문. 실패 설명의 분류 입력이다. */
  private lastErrorMessage: string | undefined = undefined;

  /**
   * 커서를 되돌려 같은 줄을 덮어쓸 수 있는가 (12회차 R12-2).
   *
   * 제자리 갱신은 **터미널 능력**이다. 파이프·리다이렉트·CI 로그에는 되돌릴 커서가 없고,
   * 거기에 `\r\x1b[K`를 쓰면 제어문자가 텍스트로 남는다. 실측:
   *
   * ```text
   * $ node out/cli.js run … 2>&1 | cat -v
   * [status] 반복 1: 준비 중^M^[[K[status] 반복 1: 백엔드에 요청 전송 : "…"
   * ```
   *
   * 이 코드 자체는 예전부터 있었지만 정지 감시에만 붙어 **느린 실행에만 드물게** 나왔다.
   * 1.5.28이 반복 상태에 `updateKey`를 달면서 모든 실행에 나오게 됐다(역검증: `updateKey`를
   * 떼면 0개, 붙이면 반복마다 1개).
   *
   * 두 번째 증상도 같은 뿌리다 — 제자리 갱신 줄은 개행으로 끝나지 않으므로, 파이프에서는
   * 연속된 상태가 한 줄에 이어 붙었다(`…before the next request[status] 반복 2: 준비 중`).
   * TTY가 아닐 때 이 갈래를 타지 않으면 둘 다 사라진다.
   *
   * 생성자 인자로 둔 이유는 **시험 가능성**이다. `process.stderr.isTTY`는 프로세스 속성이라
   * 한 프로세스에서 두 모드를 시험할 수 없다. 기본값은 그대로 실제 stderr를 본다.
   */
  private readonly supportsInPlaceUpdates: boolean;

  constructor(language: LanguageSetting = "auto", supportsInPlaceUpdates: boolean = process.stderr.isTTY === true) {
    this.language = resolveLanguageSetting(language, Intl.DateTimeFormat().resolvedOptions().locale);
    this.supportsInPlaceUpdates = supportsInPlaceUpdates;
  }

  event(event: RuntimeEvent): void {
    // Before any non-update event, finalize the partial stall line with a newline.
    if (event.type !== "status" || !("updateKey" in event && event.updateKey)) {
      if (this.activeUpdateKey !== undefined) {
        process.stderr.write("\n");
        this.activeUpdateKey = undefined;
      }
    }
    switch (event.type) {
      case "text-delta":
        process.stdout.write(sanitizeForTerminal(event.text));
        break;
      case "status": {
        const statusMsg = localizeRuntimeMessage(event.message, this.language);
        // `supportsInPlaceUpdates`가 아니면 평범한 한 줄로 낸다 — 그러면 `activeUpdateKey`가
        // 설정되지 않으므로 위·아래의 "부분 줄 마무리" 분기도 자연히 아무 일도 하지 않는다.
        if (event.updateKey && this.supportsInPlaceUpdates) {
          // Overwrite the current line so repeated stall ticks stay as one updating line.
          const prefix = this.activeUpdateKey === event.updateKey ? "\r\x1b[K" : "";
          /*
           * Plan 162: 이 렌더러가 **스스로** 내는 유일한 제어열이다. `tsafe` 밖에서 쓴다 —
           * 안에 넣으면 세탁돼 `^M^[[K` 라는 글자가 화면에 남는다(그 실측이 위 주석에 있다).
           * 뒤따르는 신뢰할 수 없는 값은 그대로 `tsafe` 를 지난다.
           */
          process.stderr.write(prefix + tsafe`[status] ${statusMsg}`);
          this.activeUpdateKey = event.updateKey;
        } else {
          process.stderr.write(tsafe`[status] ${statusMsg}\n`);
        }
        break;
      }
      case "tool-call":
        process.stderr.write(tsafe`[tool] ${event.name}\n`);
        break;
      case "tool-result":
        // Plan 169 §9: 도구 출력 게이트가 원본을 보관했으면 줄 끝에 `[stored art_…]` — 게이트가 꺼져 있으면 envelope 가 없어 지금과 같다.
        process.stderr.write(tsafe`[tool-result] ${event.name}${storedArtifactSuffix(event.result)}\n`);
        break;
      case "tool-error":
        // 정책 거부 사유는 여기로 흘러 나온다 (21회차 후속). `formatToolErrorMessage` 를
        // 먼저 태워 bash 의 구조화 실패는 그대로 요약되게 두고, 그 결과에 사전을 적용한다 —
        // 사전은 아는 문구만 옮기므로 요약된 stderr 는 원문 그대로 남는다.
        process.stderr.write(tsafe`[tool-error] ${event.name}: ${localizeRuntimeMessage(formatToolErrorMessage(event.message), this.language)}${storedArtifactSuffix(event.result)}\n`);
        break;
      case "permission-request":
        // 사용자가 허용/거부를 누르기 직전에 읽는 줄이다 — 데스크톱 승인 카드와 같은 문장이 온다.
        process.stderr.write(tsafe`[permission] ${event.tool}: ${localizeRuntimeMessage(event.reason, this.language)}\n`);
        break;
      case "user-question":
        process.stderr.write(tsafe`[question] ${event.question}\n`);
        break;
      case "user-answer":
        process.stderr.write(tsafe`[question-result] ${event.answered ? "answered" : "unanswered"}: ${event.reason}\n`);
        break;
      case "error":
        /*
         * QA v46 BUG-003: **번역 전 원문**을 기억해 둔다.
         *
         * `describeRunStop` 의 설정-오류 표는 영어 패턴이다. 번역된 문장을 넘기면 패턴이
         * 빗나가 "서버와 통신하지 못했습니다 · 잠시 후 다시" 라는 포괄 문장으로 떨어지고,
         * 서버가 멀쩡한데 주소를 확인하러 가게 된다(실측으로 둘 다 확인했다).
         * 화면에는 번역문을 찍고, **판단에는 원문을 쓴다.**
         *
         * 마지막 것만 남긴다 — 실행 중 복구된 초기 오류가 최종 실패의 원인인 양 설명되면 안 된다.
         */
        this.lastErrorMessage = event.message;
        process.stderr.write(tsafe`[error] ${localizeRuntimeMessage(event.message, this.language)}\n`);
        break;
      case "progress":
        process.stderr.write(tsafe`[progress] ${event.title ?? event.stage}: ${event.detail ?? event.status ?? "running"}\n`);
        break;
      case "recovery":
        process.stderr.write(tsafe`[recovery] ${event.tool ?? "operation"}: ${localizeRuntimeMessage(event.errorSummary ?? "recovering", this.language)}\n`);
        break;
      case "contextWindow":
        // Routine per-prompt gauge estimates ("ok") are a VSIX-only concern; only surface
        // notable context states (overflow/compaction) on the CLI to avoid per-prompt noise.
        if (event.status !== "ok") process.stderr.write(tsafe`[context] ${event.status}: ${event.detail ?? ""}\n`);
        break;
      case "promptDelivery":
        process.stderr.write(tsafe`[prompt-delivery] ${event.agentId}: ${event.status}\n`);
        break;
      case "failure":
        /*
         * 번역을 건다 — Plan 147 (QA 보고서 v45 BUG-008).
         *
         * 이 줄만 원문을 써서, 한국어 설정 실행에서 **같은 사실이 두 언어로 연달아** 나왔다:
         * `[failure]` 는 영어, 바로 아래 `[error]` 는 한국어. 사용자는 두 개의 다른 문제로
         * 읽거나, 제품이 번역을 하다 만 것으로 읽는다.
         *
         * `kind` 는 번역하지 않고 그대로 둔다 — `provider`·`write_file` 같은 식별자라
         * 옮기면 오히려 검색과 대조가 어려워진다.
         */
        process.stderr.write(tsafe`[failure] ${event.failure.kind}: ${localizeRuntimeMessage(event.failure.message, this.language)}\n`);
        break;
      case "taskState":
        process.stderr.write(tsafe`[task-state] ${event.itemType} ${event.action ?? "state"} ${event.id}: ${event.status ?? ""}\n`);
        break;
      case "agentStatus":
        process.stderr.write(tsafe`[agent] ${event.agentId}: ${event.status ?? "idle"}${event.detail ? ` — ${event.detail}` : ""}\n`);
        break;
      case "laneEvent":
        process.stderr.write(tsafe`[lane] ${event.title ?? event.kind ?? event.dedupKey}: ${event.status ?? ""}\n`);
        break;
      case "userMessage":
        process.stderr.write(tsafe`[message] ${event.message}\n`);
        break;
      case "goal":
        process.stderr.write(tsafe`[goal] ${event.status}: ${event.message}\n`);
        break;
      case "plan": {
        /*
         * 한 번의 정지를 세 줄로 적지 않는다 (9회차 B-3).
         *
         * `buildPlanRuntimeEvent`가 싣는 `updateRevision`은 그러라고 있는 값이다 — 그 주석이
         * "한 pause/completion의 inner(loop)·outer(반환)·demotion emission이 같은 revision을
         * 공유해 host가 중복 카드를 하나로 합칠 수 있게" 한다고 적는다. VS Code·데스크톱 카드는
         * 그렇게 합치는데 CLI만 합치지 않아, 실측에서 한 번의 정지가 세 줄로 나왔다 — 자세한
         * 사유 한 줄 뒤에 요약 두 줄.
         *
         * 처음 것을 남긴다. 자세한 쪽이 먼저 오기 때문이다. `updateRevision`이 없는 이벤트
         * (`planProgressEvent`처럼 plan 레코드 없이 나는 진행 표시)는 합치지 않는다.
         */
        const key = event.planId !== undefined && event.updateRevision !== undefined
          ? `${event.planId}:${event.status}:${event.updateRevision}`
          : undefined;
        if (key !== undefined && key === this.lastPlanState) break;
        this.lastPlanState = key;
        process.stderr.write(tsafe`[plan] ${event.status}: ${event.message}\n`);
        break;
      }
      case "multi-edit":
        process.stderr.write(tsafe`[multi-edit] ${event.status}: ${event.message}\n`);
        break;
      case "undo":
        process.stderr.write(tsafe`[undo] ${event.action} ${event.status}: ${event.message}\n`);
        break;
    }
  }

  slash(result: SlashCommandResult): void {
    if (result.kind === "text") process.stdout.write(tsafe`${result.text}\n`);
    if (result.kind === "error") process.stderr.write(tsafe`${result.message}\n`);
    if (result.kind === "run") process.stdout.write(tsafe`${result.prompt}\n`);
    if (result.kind === "event") this.event(result.event);
  }

  queue(event: RuntimeQueueEvent): void {
    if (event.action === "cancelled-all") {
      process.stderr.write("[queue] cancelled all queued prompts\n");
      return;
    }
    process.stderr.write(tsafe`[queue] ${event.action} ${event.item.id} (${event.item.mode}); size=${event.size}\n`);
  }

  summary(summary: RuntimeSummary): void {
    // Finalize any partial in-place line (e.g. a stall tick) so [done] starts on its own line.
    if (this.activeUpdateKey !== undefined) {
      process.stderr.write("\n");
      this.activeUpdateKey = undefined;
    }
    if (summary.text && !summary.text.endsWith("\n")) process.stdout.write("\n");
    /*
     * 성공하지 못하고 끝난 실행은 **왜 끝났는지 사람 말로** 먼저 말한다 — Plan 147
     * (QA 보고서 v45 BUG-007).
     *
     * 실측: 모델이 빈 답을 주면 사용자가 보는 것이 개발자 진단 문자열
     * (`stopReason=empty_response provider=… inputTokens=0 …`)과 `[done]` 줄뿐이었다.
     * 답도 없고 설명도 없다.
     *
     * 문장은 `describeRunStop` 이 **이미 갖고 있었다** — 데스크톱만 쓰고 있었을 뿐이다.
     * 사본을 만들지 않고 같은 판단을 부른다(Plan 147 에서 `@core` 로 옮겼다).
     *
     * `[done]` 줄은 **지우지 않는다.** 스크립트가 읽는 계약이고, 덧붙이는 것이지 바꾸는
     * 것이 아니다. 성공한 실행에는 아무것도 붙이지 않는다 — 정상 종료의 설명은 잡음이다.
     */
    if (!summary.success) {
      /*
       * QA v46 BUG-003: `cause` 를 넘긴다.
       *
       * `RunStopDescription` 에는 설정 오류(모델 미지정·401·모델 없음)를 연결 오류와 가르는
       * 표가 **이미 있었다.** 그런데 여기서 `cause` 를 주지 않아 CLI 에서는 한 번도 발화하지
       * 못했고, 네트워크로 나간 적조차 없는 실패가 "통신 실패" 로 설명됐다 — 이 저장소가
       * 반복해서 만난 "있는데 한 호스트에만 배선됨" 이다.
       */
      // 이 렌더러의 다른 줄과 같은 언어로 (종합 QA 2026-10-17, BUG-038) — 종전에는 이 두 줄만 언어 설정과 무관하게 한국어였다.
      const described = describeRunStop(summary.stopReason, {
        maxIterations: summary.iterations,
        cause: this.lastErrorMessage,
      }, this.language);
      if (described) {
        process.stderr.write(tsafe`[why] ${described.message}\n`);
        if (described.hint) process.stderr.write(tsafe`[hint] ${described.hint}\n`);
      }
    }
    process.stderr.write(tsafe`[done] stopReason=${summary.stopReason}\n`);
  }
}
