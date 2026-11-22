import type { PromptQueue, QueuedPrompt } from "./PromptQueue.js";

export interface DrainedPromptBatch {
  items: QueuedPrompt[];
  text: string;
  model?: string;
  /** Plan 102 (F-3): true only when EVERY item in the batch is a system-generated continuation
   * (`skipKeywordGate` on the queued item) — a batch that mixes in any genuinely user-typed item
   * still gets the Plan 101 unregistered-workflow-keyword check. */
  skipKeywordGate: boolean;
}

export function drainQueuedPromptBatch(queue: PromptQueue): DrainedPromptBatch | undefined {
  const first = queue.drainNext();
  if (!first) return undefined;
  const items = [first];
  while (true) {
    const next = queue.list()[0];
    if (!canBatchQueuedPrompt(first, next)) break;
    const drained = queue.drainNext();
    if (!drained) break;
    items.push(drained);
  }
  return {
    items,
    text: formatQueuedPromptBatch(items),
    model: items[items.length - 1]?.model ?? first.model,
    skipKeywordGate: items.every((item) => item.skipKeywordGate),
  };
}

/** 묶음 머리말 — 화면 복원(`SessionView.displayMessages`)이 이 글을 알아보고 사람이 친 지시만 되살린다(QA1029 VSCODE-BUG-009). */
export const QUEUED_BATCH_HEADER = [
  "The user submitted multiple queued instructions while the previous task was running.",
  "Consider them together with the conversation so far. Apply them in order, and if they conflict, prefer the later instruction.",
  "",
].join("\n");

export function formatQueuedPromptBatch(items: QueuedPrompt[]): string {
  if (items.length <= 1) return items[0]?.text ?? "";
  return [
    QUEUED_BATCH_HEADER,
    ...items.map((item, index) => `${index + 1}. ${item.text}`),
  ].join("\n");
}

/**
 * `formatQueuedPromptBatch` 의 역 — 묶음이면 사람이 친 지시들을, 아니면 `undefined` (QA1029 VSCODE-BUG-009 · T4 독립 검토).
 *
 * 묶음 글에는 지시 개수가 없으므로 번호 줄(`n. `)로 다시 나눈다. 지시 안에 사람이 친 번호 목록이 있으면 경계가 모호하다
 * (`1. 할 일:\n2. x\n2. second`). 그래서 **앞에서 가장 이른 경계**로 나눈 결과와 **뒤에서 가장 늦은 경계**로 나눈 결과를 함께 구해, 둘이
 * 같을 때만(번호가 1부터 끊김 없이, 개수 2 이상) 나눈다. 다르면 나누지 않고 머리말만 뗀 글 하나를 돌려준다 — 경계를 짐작해 지시를
 * 조용히 잘못 자르는 것보다, 사람이 친 글을 그대로 한 덩어리로 보이는 편이 낫다. 엔진 문구는 바꾸지 않는다.
 */
export function queuedPromptBatchItems(text: string): string[] | undefined {
  if (!text.startsWith(QUEUED_BATCH_HEADER)) return undefined;
  const body = text.slice(QUEUED_BATCH_HEADER.length + 1);
  const lines = body.split("\n");
  const starts = (index: number, n: number) => lines[index]!.startsWith(`${n}. `);
  // 앞에서: 1 은 첫 줄이어야 하고, n+1 은 n 뒤의 첫 `n+1. ` 줄.
  if (lines.length === 0 || !starts(0, 1)) return body.trim() ? [body] : undefined;
  const early: number[] = [0];
  for (let index = 1; index < lines.length; index += 1) {
    if (starts(index, early.length + 1)) early.push(index);
  }
  const count = early.length;
  // 뒤에서: 같은 개수로, n 은 n+1 경계 앞의 마지막 `n. ` 줄(1 은 첫 줄 고정).
  const late: number[] = new Array<number>(count);
  late[0] = 0;
  let limit = lines.length;
  for (let n = count; n >= 2; n -= 1) {
    let found = -1;
    for (let index = limit - 1; index >= 1; index -= 1) {
      if (starts(index, n)) {
        found = index;
        break;
      }
    }
    if (found < 0) return [body];
    late[n - 1] = found;
    limit = found;
  }
  if (count < 2 || early.some((index, n) => index !== late[n])) return [body];
  return early.map((start, n) => {
    const end = n + 1 < count ? early[n + 1]! : lines.length;
    return [lines[start]!.slice(`${n + 1}. `.length), ...lines.slice(start + 1, end)].join("\n");
  });
}

function canBatchQueuedPrompt(anchor: QueuedPrompt, next: QueuedPrompt | undefined): next is QueuedPrompt {
  if (!next) return false;
  if (anchor.mode !== "queue" || next.mode !== "queue") return false;
  if (looksLikeSlashCommand(anchor.text) || looksLikeSlashCommand(next.text)) return false;
  return (anchor.model ?? "") === (next.model ?? "");
}

function looksLikeSlashCommand(text: string): boolean {
  return text.trim().startsWith("/");
}
