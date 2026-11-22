/**
 * 터미널에 나가는 **신뢰할 수 없는 글자**를 무해하게 만든다 — Plan 162 (QA v50 BUG-019).
 *
 * ## 무엇이 문제였나
 *
 * 진짜 ESC 바이트를 돌려주는 가짜 provider 를 띄워 재 봤다(재현 5/5).
 *
 * ```text
 * 모델 응답: "ANSWER\x1b[31m\x1b[2J\x1b]0;PWNED\x07DONE"
 * 터미널 출력: 그대로. ESC 3개가 원문 그대로 나갔다.
 * ```
 *
 * `\x1b[2J` 는 화면을 지우고, `\x1b]0;…\x07` 는 터미널 창 제목을 바꾼다. 커서를 옮겨
 * 앞서 찍힌 줄을 덮어쓰는 것도 된다 — 즉 **이미 출력된 승인 요청이나 경고를 지우고 다른
 * 글자로 바꿔 놓을 수 있다.** 프롬프트 쪽도 같았다(상태줄이 프롬프트를 되비친다).
 *
 * AGENTS.md 는 "사용자 입력, 파일, 네트워크, 외부 API, 플러그인 및 LLM 출력은 신뢰하지
 * 않는다" 고 적는다. 여기가 그 문장이 닿는 자리다. 모델 응답은 원격 endpoint 가 주는
 * 바이트이고, 그 endpoint 가 늘 우리 편이라는 보장이 없다.
 *
 * ## 지우지 않고 **보이게** 만든다
 *
 * 조용히 버리면 무슨 일이 있었는지 아무도 모른다. 캐럿 표기(`^[`)로 바꾸면 무해해지면서
 * 흔적이 남는다 — 이상한 응답을 받았을 때 그것을 알아차릴 수 있어야 한다.
 *
 * ## 무엇을 남기나
 *
 * `\n` 과 `\t` 는 그대로 둔다. 이 둘이 없으면 여러 줄 답과 코드가 한 줄로 뭉개진다.
 * `\r\n` 은 `\n` 으로 고치고, **혼자 남은 `\r`** 은 캐럿으로 바꾼다 — 줄 앞으로 커서를
 * 되돌려 방금 찍은 줄을 덮어쓰는 것이 위 공격의 가장 싼 형태다.
 *
 * C1(U+0080–U+009F)도 바꾼다. 일부 터미널은 U+009B 를 CSI 로 해석해서, ESC 를 막아도
 * 그쪽으로 같은 일을 할 수 있다.
 */

/** 제어문자를 캐럿 표기로. `\x00`→`^@`, `\x1b`→`^[`, `\x7f`→`^?`. */
function caret(code: number): string {
  if (code === 0x7f) return "^?";
  return `^${String.fromCharCode(code + 0x40)}`;
}

/**
 * 한 값을 터미널에 내보내도 안전하게 만든다.
 *
 * 문자열이 아니면 그대로 문자열로 만든 뒤 같은 처리를 한다 — 숫자·불리언이 섞여 들어오는
 * 자리가 있고, 거기서 형을 따지다 빠뜨리면 그 자리만 통로가 된다.
 */
export function sanitizeForTerminal(value: unknown): string {
  const text = typeof value === "string" ? value : String(value ?? "");
  let out = "";
  // CRLF 를 먼저 접는다. 접지 않으면 윈도우에서 온 평범한 글이 전부 `^M` 로 얼룩진다.
  const normalized = text.replace(/\r\n/g, "\n");
  for (const char of normalized) {
    const code = char.codePointAt(0) ?? 0;
    if (char === "\n" || char === "\t") {
      out += char;
      continue;
    }
    if (code < 0x20 || code === 0x7f) {
      out += caret(code);
      continue;
    }
    if (code >= 0x80 && code <= 0x9f) {
      // 캐럿 표기가 없는 범위다. 자리를 남기되 해석되지 않게 한다.
      out += "�";
      continue;
    }
    out += char;
  }
  return out;
}

/**
 * 태그드 템플릿: **우리가 쓴 글자는 그대로, 끼워 넣는 값만** 세탁한다.
 *
 * 쓰기 지점마다 손으로 `sanitizeForTerminal(...)` 을 부르게 하면 반드시 빠뜨린다 —
 * 이 렌더러에는 쓰기 지점이 스물다섯 곳이 넘고, 이벤트가 늘 때마다 하나씩 는다.
 * 문자열을 만드는 방식 자체를 바꾸면 새 이벤트가 통로를 새로 열 수 없다.
 *
 * 렌더러 자신의 제어열(상태줄을 제자리에서 지우는 `\r\x1b[K`)은 리터럴이 아니라 값으로
 * 오므로, 그것만 이 템플릿 **밖에서** 쓴다. 예외가 하나뿐이고 그 자리에 이유가 적혀 있는
 * 편이, 스물다섯 곳을 믿는 것보다 낫다.
 */
export function tsafe(strings: TemplateStringsArray, ...values: unknown[]): string {
  let out = strings[0] ?? "";
  for (let index = 0; index < values.length; index += 1) {
    out += sanitizeForTerminal(values[index]);
    out += strings[index + 1] ?? "";
  }
  return out;
}
