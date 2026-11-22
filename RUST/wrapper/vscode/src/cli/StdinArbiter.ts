/**
 * Single owner of TTY stdin in CLI mode. Routes incoming lines to:
 * 1. The first pending readLine() caller (promptQueue), or
 * 2. The active control handler (RuntimeController steering lines).
 *
 * Without this arbiter, RuntimeController.startTtyInputReader() and readLine()
 * both attach process.stdin "data" listeners, causing the same keystroke to be
 * delivered to both. A "y" typed at a permission prompt would also be seen by
 * RuntimeController and treated as a steer command.
 */
export const CANCELLED_LINE = "\u0000cancelled";

class StdinArbiter {
  private controlHandler?: (line: string) => void;
  private readonly promptQueue: Array<(line: string) => void> = [];
  private buffer = "";
  private running = false;
  private listenersAttached = false;

  setControlHandler(handler: ((line: string) => void) | undefined): void {
    this.controlHandler = handler;
    if (handler && !this.running) this.start();
    // Release stdin when nothing is listening anymore. A resumed stdin with a "data" listener keeps
    // the Node event loop alive, so without this the CLI process never exits after the run finishes
    // (main.ts only sets process.exitCode) — a silent "finished but hangs in the shell" stall.
    if (!handler) this.stopIfIdle();
  }

  readLine(): Promise<string> {
    if (!this.running) this.start();
    return new Promise<string>((resolve) => {
      this.promptQueue.push((line) => {
        resolve(line);
        this.stopIfIdle();
      });
    });
  }

  /** 기다리는 입력을 모두 빈 값 없이 끝낸다 — `cancel` 이 받는다 (2026-11-04 QA BUG-030). */
  cancelPending(): void {
    const waiting = this.promptQueue.splice(0);
    for (const waiter of waiting) waiter(CANCELLED_LINE);
    this.stopIfIdle();
  }

  private start(): void {
    if (this.running) return;
    this.running = true;
    if (this.listenersAttached) {
      // Listeners survive a pause; just resume the stream. Re-attaching would deliver every
      // keystroke twice — the exact double-dispatch bug this arbiter exists to prevent.
      process.stdin.resume();
      return;
    }
    this.listenersAttached = true;
    process.stdin.setEncoding("utf8");
    process.stdin.on("data", (chunk: string) => {
      this.buffer += chunk;
      let index = this.buffer.indexOf("\n");
      while (index >= 0) {
        const line = this.buffer.slice(0, index).replace(/\r$/, "");
        this.buffer = this.buffer.slice(index + 1);
        this.dispatch(line);
        index = this.buffer.indexOf("\n");
      }
    });
    process.stdin.on("end", () => {
      let waiter = this.promptQueue.shift();
      while (waiter) {
        waiter("");
        waiter = this.promptQueue.shift();
      }
    });
    process.stdin.resume();
  }

  private dispatch(line: string): void {
    const next = this.promptQueue.shift();
    if (next) {
      next(line);
    } else {
      this.controlHandler?.(line);
    }
  }

  /** Pause stdin when no control handler and no pending readLine() remain, so the process can exit. */
  private stopIfIdle(): void {
    if (!this.running || this.controlHandler || this.promptQueue.length > 0) return;
    this.running = false;
    process.stdin.pause();
  }
}

export const stdinArbiter = new StdinArbiter();
