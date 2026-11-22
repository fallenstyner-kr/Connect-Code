/**
 * SSE(text/event-stream) 줄 단위 파서 — Plan 167 F-10.
 *
 * WHATWG HTML "Server-sent events" 의 해석 규칙을 따른다.
 *   - 줄 끝: CRLF · LF · CR 를 섞어 써도 된다. CR 이 조각 끝에 오면 다음 조각 맨 앞의 LF 는
 *     같은 줄 끝으로 보고 건너뛴다(빈 줄로 세지 않는다).
 *   - 스트림 맨 앞의 BOM(U+FEFF)은 한 번만 뗀다.
 *   - `:` 로 시작하는 줄은 주석. `field: value` 에서 콜론 뒤 공백은 **하나만** 뗀다. 콜론이 없으면
 *     줄 전체가 필드 이름이고 값은 빈 문자열이다.
 *   - `data` 는 LF 로 잇고 빈 줄에서 이벤트를 낸다. **data 줄이 하나도 없으면 내지 않는다**
 *     (event·id·retry 만 있는 블록). event 이름은 빈 줄마다 비운다 — 다음 이벤트로 새지 않는다.
 *
 * WHATWG 와 일부러 다른 점 두 가지:
 *   1. **EOF 호환(M-01).** WHATWG 는 빈 줄 없이 끝난 마지막 이벤트를 버리지만, 이 파서의 `flush()` 는
 *      data 가 있는 미완 이벤트를 낸다. `data: [DONE]` 한 줄로 끝내는 서버가 있고, 버리면
 *      그런 서버에서 "closed before [DONE]" 로 실행이 실패한다(`test/schema.test.ts` 의 SSE 시험).
 *      data 없는 미완 이벤트는 버린다.
 *   2. **id·retry 는 그 블록에 적힌 값만 싣는다.** WHATWG 의 "last event ID" 처럼 다음 이벤트로
 *      이어 붙이지 않는다 — 재연결하는 소비처가 없고, 기존 이벤트 모양(`SseEvent`)과 시험이
 *      블록 단위 값을 전제한다.
 *
 * 상한: 한 이벤트가 쌓는 **UTF-8 바이트**(필드 값 + 끝나지 않은 줄)가 16 MiB 를 넘으면 던지고
 * 상태를 비운다. 이벤트 경계가 있으면 스트림 전체 크기와는 무관하다.
 *
 * 로그 계약: 계측 없음. 파서는 로거를 받지 않고 아무것도 기록하지 않는다. 상한 초과는 예외로만
 * 알리고, 그 메시지에는 크기 숫자만 싣는다(내용 0). 파싱 실패 진단 문구(`sseParseFailureDetail`)도
 * 순번·바이트 수·코드만 만든다 — 원문 발췌를 싣지 않는다(Plan 167 §4.1). 기록 여부는 호출하는
 * provider 의 오류 경로가 정한다.
 */
export interface SseEvent {
  event?: string;
  data: string;
  id?: string;
  retry?: number;
}

// 16 MiB per event: large enough for any legitimate SSE event, small enough to catch a runaway server.
const MAX_EVENT_BYTES = 16 * 1024 * 1024;

const LF = 0x0a;
const CR = 0x0d;
const COLON = 0x3a;
const SPACE = 0x20;
const BOM = 0xfeff;

export class SseParser {
  /** 아직 줄 끝을 보지 못한 줄의 앞부분. */
  private pending = "";
  private pendingBytes = 0;
  /** 앞 조각이 CR 로 끝났다 — 다음 조각 맨 앞의 LF 는 그 CR 의 짝이다. */
  private skipLeadingLf = false;
  private bomChecked = false;
  private data: string[] = [];
  private event: string | undefined;
  private id: string | undefined;
  private retry: number | undefined;
  private eventBytes = 0;

  push(chunk: string): SseEvent[] {
    const events: SseEvent[] = [];
    let text = chunk;
    if (!this.bomChecked && text.length > 0) {
      this.bomChecked = true;
      if (text.charCodeAt(0) === BOM) text = text.slice(1);
    }
    let start = 0;
    if (this.skipLeadingLf && text.length > 0) {
      this.skipLeadingLf = false;
      if (text.charCodeAt(0) === LF) start = 1;
    }
    for (let i = start; i < text.length; i++) {
      const code = text.charCodeAt(i);
      if (code !== LF && code !== CR) continue;
      const line = this.pending + text.slice(start, i);
      this.pending = "";
      this.pendingBytes = 0;
      if (code === CR) {
        if (i + 1 < text.length) {
          if (text.charCodeAt(i + 1) === LF) i++;
        } else {
          this.skipLeadingLf = true;
        }
      }
      start = i + 1;
      this.processLine(line, events);
    }
    if (start < text.length) {
      const rest = text.slice(start);
      this.pending += rest;
      this.pendingBytes += utf8ByteLength(rest);
      this.enforceCap();
    }
    return events;
  }

  /** 스트림 끝. 끝나지 않은 마지막 줄을 읽고, data 가 있는 미완 이벤트를 낸다(EOF 호환 — 머리말 1). */
  flush(): SseEvent[] {
    const events: SseEvent[] = [];
    try {
      if (this.pending) {
        const line = this.pending;
        this.pending = "";
        this.pendingBytes = 0;
        this.processLine(line, events);
      }
      this.dispatch(events);
    } finally {
      this.reset();
    }
    return events;
  }

  private processLine(line: string, events: SseEvent[]): void {
    if (line === "") {
      this.dispatch(events);
      return;
    }
    if (line.charCodeAt(0) === COLON) return;
    const separator = line.indexOf(":");
    const field = separator >= 0 ? line.slice(0, separator) : line;
    let value = separator >= 0 ? line.slice(separator + 1) : "";
    if (value.charCodeAt(0) === SPACE) value = value.slice(1);
    if (field === "data") {
      this.data.push(value);
      this.eventBytes += utf8ByteLength(value) + 1;
    } else if (field === "event") {
      this.event = value;
      this.eventBytes += utf8ByteLength(value);
    } else if (field === "id") {
      this.id = value;
      this.eventBytes += utf8ByteLength(value);
    } else if (field === "retry") {
      const parsed = Number.parseInt(value, 10);
      if (Number.isFinite(parsed)) this.retry = parsed;
    }
    this.enforceCap();
  }

  private dispatch(events: SseEvent[]): void {
    if (this.data.length > 0) {
      events.push({ event: this.event, id: this.id, retry: this.retry, data: this.data.join("\n") });
    }
    this.data = [];
    this.event = undefined;
    this.id = undefined;
    this.retry = undefined;
    this.eventBytes = 0;
  }

  private enforceCap(): void {
    const total = this.eventBytes + this.pendingBytes;
    if (total <= MAX_EVENT_BYTES) return;
    this.reset();
    throw new Error(`SSE buffer exceeded ${MAX_EVENT_BYTES} bytes (got ${total}); server sent data without SSE boundary markers`);
  }

  private reset(): void {
    this.pending = "";
    this.pendingBytes = 0;
    this.skipLeadingLf = false;
    this.bomChecked = false;
    this.data = [];
    this.event = undefined;
    this.id = undefined;
    this.retry = undefined;
    this.eventBytes = 0;
  }
}

/**
 * JSON 파싱 실패 진단 꼬리표 — 이벤트 순번(1부터)·UTF-8 바이트 수·고정 코드만 싣는다.
 * 원문은 인자·키를 담을 수 있으므로 발췌하지 않는다(Plan 167 §4.1).
 */
export function sseParseFailureDetail(eventIndex: number, data: string): string {
  return `event #${eventIndex}, ${utf8ByteLength(data)} bytes, code invalid-json`;
}

/** UTF-16 문자열의 UTF-8 인코딩 길이. 짝 없는 서로게이트는 U+FFFD(3바이트)로 센다. */
function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length && (text.charCodeAt(i + 1) & 0xfc00) === 0xdc00) {
      bytes += 4;
      i++;
    } else bytes += 3;
  }
  return bytes;
}
