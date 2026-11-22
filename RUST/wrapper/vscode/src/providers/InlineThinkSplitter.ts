/*
 * content 선두의 `<think>…</think>` 를 사고로 떼어 낸다 (Plan 167 F-09, RC-09).
 *
 * `--reasoning-format none` 류 서버는 사고를 `reasoning_content` 필드가 아니라 답 글(`content`) 안에 태그로 싣는다.
 * 그대로 두면 사고가 대화 기록에 저장되고, 다음 요청마다 재전송되고, 압축 입력에도 들어간다.
 *
 * 규칙:
 * - **선두 블록 하나만.** 앞쪽 공백 뒤 첫 글자가 `<think>` 일 때만 분리한다. 본문 중간의 `<think>` 는 사용자 코드·문서일
 *   수 있으므로 글 그대로 둔다. 선두가 아니라고 정해지면 그 뒤는 끝까지 그대로 통과한다.
 * - 조각 경계에 태그가 걸쳐도 동작한다 — 태그일 수 있는 앞부분만 쥔다(최대 {@link INLINE_THINK_MAX_HOLD_CHARS}자).
 * - 닫는 태그 뒤의 빈 줄과 태그와 같은 줄의 공백은 답에 넣지 않는다. 답 첫 줄의 **들여쓰기는 남긴다** — 코드 블록 · 들여쓴
 *   목록으로 시작하는 답의 모양이 바뀌지 않게(Plan 167 리뷰 L-10: 전에는 `trimStart` 가 들여쓰기까지 지웠다). 공백만 온 동안은
 *   다음 조각까지 쥔다(들여쓰기가 조각 경계에 걸쳐도 같다).
 * - 닫는 태그 없이 끝나면(`finish`) 쥔 것 전부가 사고이고 답은 빈 문자열이다(계획 F-09 — 현재의 빈 응답 경로로 간다).
 *   선두 여부를 정하기 전에 끝나면(`<thi` 만 옴) 쥔 것은 글이다 — 글자를 잃지 않는다.
 *
 * 로그 계약: 계측 없음 — 순수 상태 기계다. 아무것도 기록하지 않고 실패 경로가 없다.
 */

const OPEN_TAG = "<think>";
const CLOSE_TAG = "</think>";

/** 선두 여부를 정하기 전에 쥐는 최대 글자 수(앞 공백 포함). 넘으면 선두 블록이 아니라고 보고 글로 흘려보낸다. */
export const INLINE_THINK_MAX_HOLD_CHARS = 16;

export interface InlineThinkParts {
  reasoning?: string;
  text?: string;
}

type SplitState = "start" | "thinking" | "after" | "text";

export class InlineThinkSplitter {
  private state: SplitState = "start";
  private held = "";
  /** `after` 상태: 닫는 태그 뒤에 줄바꿈을 이미 지났나 — 지났으면 쥔 공백은 답 첫 줄의 들여쓰기다. */
  private afterLineBreak = false;

  /** 조각 하나를 받아, 지금 확정된 사고·글을 돌려준다. 확정되지 않은 부분은 다음 조각이나 `finish` 까지 쥔다. */
  push(chunk: string): InlineThinkParts {
    if (this.state === "text") return chunk ? { text: chunk } : {};
    this.held += chunk;
    return this.drain();
  }

  /** 스트림이 끝났다(정상·EOF·오류). 쥔 것을 내놓는다. 두 번 불러도 두 번째는 빈 결과다. */
  finish(): InlineThinkParts {
    const held = this.held;
    const state = this.state;
    this.held = "";
    this.state = "text";
    if (!held) return {};
    if (state === "thinking") return { reasoning: held };
    if (state === "start") return { text: held };
    return {};
  }

  private drain(): InlineThinkParts {
    let reasoning = "";
    let text = "";
    for (;;) {
      if (this.state === "start") {
        const rest = this.held.trimStart();
        if (rest.startsWith(OPEN_TAG)) {
          this.held = rest.slice(OPEN_TAG.length);
          this.state = "thinking";
          continue;
        }
        // 아직 태그의 앞부분일 수 있다(공백만 왔거나 `<thi` 까지) — 상한 안에서만 기다린다.
        if (OPEN_TAG.startsWith(rest) && this.held.length <= INLINE_THINK_MAX_HOLD_CHARS) break;
        text += this.held;
        this.held = "";
        this.state = "text";
        break;
      }
      if (this.state === "thinking") {
        const close = this.held.indexOf(CLOSE_TAG);
        if (close >= 0) {
          reasoning += this.held.slice(0, close);
          this.held = this.held.slice(close + CLOSE_TAG.length);
          this.state = "after";
          continue;
        }
        const keep = partialSuffixLength(this.held, CLOSE_TAG);
        reasoning += this.held.slice(0, this.held.length - keep);
        this.held = this.held.slice(this.held.length - keep);
        break;
      }
      if (this.state === "after") {
        // 첫 글자 앞의 마지막 줄바꿈까지(빈 줄들)는 버리고, 그 뒤 공백(들여쓰기)은 남긴다. 줄바꿈이 없었으면 태그와 같은 줄의 공백이다.
        const firstContent = this.held.search(/\S/);
        const lead = firstContent < 0 ? this.held : this.held.slice(0, firstContent);
        const lastBreak = Math.max(lead.lastIndexOf("\n"), lead.lastIndexOf("\r"));
        if (lastBreak >= 0) {
          this.held = this.held.slice(lastBreak + 1);
          this.afterLineBreak = true;
        }
        if (firstContent < 0) break; // 공백만 — 들여쓰기일 수 있으니 다음 조각까지 쥔다(끝나면 `finish` 가 버린다)
        text += this.afterLineBreak ? this.held : this.held.trimStart();
        this.held = "";
        this.state = "text";
        break;
      }
      break;
    }
    return { ...(reasoning ? { reasoning } : {}), ...(text ? { text } : {}) };
  }
}

/** `text` 의 끝이 `tag` 의 앞부분과 겹치는 가장 긴 길이(태그 전체 길이 미만). 그만큼은 다음 조각을 보고 정한다. */
function partialSuffixLength(text: string, tag: string): number {
  for (let length = Math.min(tag.length - 1, text.length); length > 0; length -= 1) {
    if (tag.startsWith(text.slice(text.length - length))) return length;
  }
  return 0;
}
