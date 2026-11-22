import type { ConnectSettings } from "../../../config/schema.js";
import { isProtectedToolName, reduceStructured } from "../../tools/output/ToolResultEnvelope.js";
import type { HookResult, PostToolUseContext, ConnectHook } from "../types.js";

/*
 * 출력 절단 훅 — Plan 38 · Plan 169 §5.8.
 *
 * - 문자열 결과: 종전 그대로 앞부분 + 표지.
 * - 구조화 결과(Plan 169 §5.8 — 게이트와 독립인 결함 수정, Plan 166 D-14 예외): 예전에는 `JSON.stringify(...).slice(0, max)` 로 잘라
 *   **깨진 JSON 문자열**을 돌려줬다(read_file · grep · web_fetch · `mcp_` 는 보호 목록 밖이라 20,000자를 넘으면 지금도 그렇게 잘렸다).
 *   이제 문자열 필드는 앞+뒤로, 긴 배열은 앞 원소로 줄여 **형태를 유지한 객체**를 돌려준다(Plan 38 원래 요구 "string 필드만 절단").
 *   루트가 객체면 `outputTruncated` 를 덧붙여 줄였다는 사실을 말한다.
 * - 게이트가 처리한 결과(`gateProcessed`)는 건너뛴다 — 게이트가 이미 프로파일 예산으로 줄였다.
 *
 * 로그 계약: 계측 없음 — 결과 치환만 한다(훅 실행기의 상태 사건이 실패를 알린다).
 */

// Entries ending with "_" or matching common prefix sentinels (session_, worker_task) are prefix matches — one judgement
// shared with the tool output gate (Plan 169 review H-3).
const isProtected = isProtectedToolName;

/** `outputTruncated` 표지를 위해 남겨 두는 글자 수. */
const MARKER_RESERVE_CHARS = 120;

function serializedLength(value: unknown): number {
  try {
    return JSON.stringify(value)?.length ?? 0;
  } catch {
    return String(value).length;
  }
}

export function createToolOutputTruncatorHook(settings: ConnectSettings): ConnectHook<PostToolUseContext> {
  const cfg = settings.hooks.toolOutputTruncator;

  return {
    id: "tool-output-truncator",
    event: "postToolUse",
    async run(ctx: PostToolUseContext): Promise<HookResult | undefined> {
      if (!ctx.ok) return undefined;
      if (ctx.gateProcessed) return undefined;
      if (isProtected(ctx.toolName, cfg.protectedTools)) return undefined;

      if (typeof ctx.result === "string") {
        const resultStr = ctx.result;
        if (!resultStr || resultStr.length <= cfg.maxOutputChars) return undefined;
        const truncated = resultStr.slice(0, cfg.maxOutputChars);
        const meta = `\n\n[output truncated: original ${resultStr.length} chars, showing first ${cfg.maxOutputChars}, strategy=head]`;
        return { replaceResult: truncated + meta };
      }

      const originalChars = serializedLength(ctx.result);
      if (!originalChars || originalChars <= cfg.maxOutputChars) return undefined;
      const { value } = reduceStructured(ctx.result, Math.max(256, cfg.maxOutputChars - MARKER_RESERVE_CHARS), serializedLength);
      const replaced = value && typeof value === "object" && !Array.isArray(value)
        ? { ...(value as Record<string, unknown>), outputTruncated: { originalChars, maxOutputChars: cfg.maxOutputChars, strategy: "structure" } }
        : value;
      return { replaceResult: replaced };
    },
  };
}
