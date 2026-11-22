import { randomUUID } from "node:crypto";
import { safeDiagnosticWrite } from "./StreamWriteDeadline.js";

export type QueuedPromptMode = "queue" | "inject" | "abort-redirect";

export interface QueuedPrompt {
  id: string;
  text: string;
  enqueuedAt: string;
  mode: QueuedPromptMode;
  // Per-prompt model override captured at enqueue time. Preserves the user's model selection
  // when prompts are queued while the runtime is busy, so the selected model is honored on drain
  // instead of silently falling back to the profile default.
  model?: string;
  /** Plan 102 (F-3): true when this item is a system-generated continuation (a slash `kind:"run"`
   * result re-enqueued for the next turn), never text the user typed. Lets the drain path skip the
   * Plan 101 unregistered-workflow-keyword check for it — see QueuedPromptContext.ts. */
  skipKeywordGate?: boolean;
  /**
   * 호스트 화면이 이 지시에 붙인 id (R183-07 검토 후속). 실행이 시작될 때 호스트가 `streamStart.promptIds` 로 돌려주어, 웹뷰가 그 지시의
   * 말풍선만 대기 표시를 떼고 그 아래에 답을 그린다. 체계가 넣은 항목(재개 · `kind:"run"`)에는 없다.
   */
  clientId?: string;
  /**
   * 한 항목이 여러 화면 지시를 담을 때(엔진이 끝나 못 읽은 지시 여럿을 합쳐 다시 띄운 첫 지시가 자동 재개로 대기열에 다시 들어간 경우)의 id 전부.
   * 있으면 `clientId` 는 그 마지막이다(종전 호출부 호환). 읽을 때는 `promptClientIdsOf` 로 펼친다 (3차 검토 M1).
   */
  clientIds?: string[];
}

/** 항목이 지닌 화면 지시 id 전부 — `clientIds` 가 있으면 그것, 아니면 `clientId` 하나. 모양이 맞는 것만. */
export function promptClientIdsOf(item: { clientId?: string; clientIds?: readonly string[] }): string[] {
  const ids = item.clientIds && item.clientIds.length ? item.clientIds : item.clientId ? [item.clientId] : [];
  return ids.filter(isPromptClientId);
}

/** 화면이 붙인 지시 id 의 모양 — 조종 파일 · 명령줄 · 웹뷰 메시지에서 온 값이라 그대로 믿지 않는다. 맞지 않으면 id 없이 다룬다. */
export function isPromptClientId(value: unknown): value is string {
  // 영문자 · 숫자로 시작한다 — `-` 로 시작하면 명령줄에서 플래그로 읽혀(`--prompt-id --yes`) 엔진이 죽었다(2차 검토 N4). C# `ControlFile.IsPromptId` 와 같다.
  return typeof value === "string" && /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(value);
}

type PromptQueueEvent = "added" | "removed" | "drained" | "cleared";

// A-L01: bound the queue so a runaway external writer (control-file polling) cannot grow it
// without limit. When full, the oldest queued prompt is dropped to make room.
const MAX_QUEUE_SIZE = 1000;

export class PromptQueue {
  private readonly items: QueuedPrompt[] = [];
  private readonly listeners = new Map<PromptQueueEvent, Array<(item: QueuedPrompt) => void>>();
  private sequence = 0;

  enqueue(text: string, mode: QueuedPromptMode = "queue", model?: string, skipKeywordGate = false, clientId?: string | readonly string[]): QueuedPrompt {
    const item = this.createItem(text, mode, model, skipKeywordGate, clientId);
    this.items.push(item);
    this.enforceCap();
    this.emit("added", item);
    return item;
  }

  enqueueFront(text: string, mode: QueuedPromptMode = "queue", model?: string, skipKeywordGate = false, clientId?: string | readonly string[]): QueuedPrompt {
    const item = this.createItem(text, mode, model, skipKeywordGate, clientId);
    this.items.unshift(item);
    this.enforceCap();
    this.emit("added", item);
    return item;
  }

  /** A-L01: drop oldest entries beyond the cap so the queue cannot grow unboundedly. */
  private enforceCap(): void {
    while (this.items.length > MAX_QUEUE_SIZE) {
      const dropped = this.items.shift();
      if (dropped) this.emit("removed", dropped);
    }
  }

  private createItem(text: string, mode: QueuedPromptMode, model?: string, skipKeywordGate = false, clientId?: string | readonly string[]): QueuedPrompt {
    this.sequence += 1;
    const ids = (typeof clientId === "string" ? [clientId] : clientId ?? []).filter(isPromptClientId);
    return {
      id: `queued-${Date.now()}-${this.sequence}-${randomUUID().slice(0, 8)}`,
      text,
      enqueuedAt: new Date().toISOString(),
      mode,
      model,
      skipKeywordGate,
      ...(ids.length ? { clientId: ids[ids.length - 1] } : {}),
      ...(ids.length > 1 ? { clientIds: ids } : {}),
    };
  }

  cancel(id: string): boolean {
    const index = this.items.findIndex((item) => item.id === id);
    if (index < 0) return false;
    const [item] = this.items.splice(index, 1);
    this.emit("removed", item);
    return true;
  }

  clear(): number {
    const removed = this.items.splice(0, this.items.length);
    for (const item of removed) this.emit("cleared", item);
    return removed.length;
  }

  list(): QueuedPrompt[] {
    return [...this.items];
  }

  drainNext(): QueuedPrompt | undefined {
    const item = this.items.shift();
    if (item) this.emit("drained", item);
    return item;
  }

  on(event: PromptQueueEvent, fn: (item: QueuedPrompt) => void): void {
    const current = this.listeners.get(event) ?? [];
    current.push(fn);
    this.listeners.set(event, current);
  }

  private emit(event: PromptQueueEvent, item: QueuedPrompt): void {
    for (const listener of this.listeners.get(event) ?? []) {
      try {
        listener(item);
      } catch (err) {
        safeDiagnosticWrite(process.stderr, `PromptQueue: listener error on "${event}": ${err instanceof Error ? err.message : String(err)}\n`);
      }
    }
  }
}
