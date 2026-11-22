import { CANCELLED_LINE, stdinArbiter } from "./StdinArbiter.js";

// In TTY mode all callers go through StdinArbiter so their reads are interleaved with
// RuntimeController's steering input without race conditions. In non-TTY (piped) mode
// the arbiter is not active, so we fall back to a serialized promise chain.
let _readLineQueue: Promise<string> = Promise.resolve("");
let _cancelPipedRead: (() => void) | undefined;

/** 한 줄을 읽는다. `cancelPendingReadLines` 로 취소되면 `undefined` — 빈 줄과 다르다(빈 줄은 질문의 기본값을 고른다). */
export async function readLine(): Promise<string | undefined> {
  if (process.stdin.isTTY) {
    const line = await stdinArbiter.readLine();
    return line === CANCELLED_LINE ? undefined : line;
  }
  _readLineQueue = _readLineQueue.then(() => _readLineOnce());
  const line = await _readLineQueue;
  return line === CANCELLED_LINE ? undefined : line;
}

/** 기다리는 입력을 끝낸다 (Ctrl+C, 2026-11-04 QA BUG-030). */
export function cancelPendingReadLines(): void {
  stdinArbiter.cancelPending();
  _cancelPipedRead?.();
}

function _readLineOnce(): Promise<string> {
  return new Promise((resolve) => {
    let data = "";
    let finished = false;
    const cleanup = () => {
      process.stdin.off("data", onData);
      process.stdin.off("end", onEnd);
    };
    const finish = (value: string = data) => {
      if (finished) return;
      finished = true;
      _cancelPipedRead = undefined;
      cleanup();
      resolve(value);
    };
    _cancelPipedRead = () => finish(CANCELLED_LINE);
    const onData = (chunk: string) => {
      data += chunk;
      if (data.includes("\n")) finish();
    };
    const onEnd = () => finish();
    process.stdin.setEncoding("utf8");
    process.stdin.on("data", onData);
    process.stdin.on("end", onEnd);
    process.stdin.resume();
  });
}
