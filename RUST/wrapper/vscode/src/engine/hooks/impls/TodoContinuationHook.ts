import type { ConnectHook, StopContext, HookResult } from "../types.js";

const MAX_CONTINUATION_RETRIES = 3;
const CONTINUATION_PREFIX = "[Todo Continuation]";

interface TodoItem {
  id?: string;
  title?: string;
  status?: string;
}

function extractTodoItems(content: string): TodoItem[] {
  try {
    const parsed = JSON.parse(content) as Record<string, unknown>;
    const items =
      (parsed?.content as Record<string, unknown>)?.items ??
      parsed?.items;
    if (Array.isArray(items)) return items as TodoItem[];
  } catch {
    // ignore parse errors
  }
  return [];
}

export function createTodoContinuationHook(): ConnectHook<StopContext> {
  return {
    id: "todo-continuation",
    event: "stop",
    async run(ctx: StopContext): Promise<HookResult | undefined> {
      if (ctx.stopReason !== "final_answer" && ctx.stopReason !== "max_iterations") return undefined;
      if (!ctx.settings.hooks.sessionRecovery.todoContinuation.enabled) return undefined;

      const previousAttempt = ctx.continuation?.kind === "todo_continuation"
        ? ctx.continuation.attempt
        : continuationAttempt(ctx.prompt);
      if (previousAttempt >= MAX_CONTINUATION_RETRIES) return undefined;
      const attempt = previousAttempt + 1;

      // Build a map of toolCallId -> toolName from all assistant messages
      const toolCallNames = new Map<string, string>();
      for (const msg of ctx.sessionMessages) {
        if (msg.role === "assistant" && msg.toolCalls) {
          for (const call of msg.toolCalls) {
            toolCallNames.set(call.id, call.name);
          }
        }
      }

      // Find the most recent todo_write tool result
      for (let i = ctx.sessionMessages.length - 1; i >= 0; i--) {
        const msg = ctx.sessionMessages[i];
        if (
          msg.role === "tool" &&
          msg.toolCallId &&
          toolCallNames.get(msg.toolCallId) === "todo_write"
        ) {
          const items = extractTodoItems(typeof msg.content === "string" ? msg.content : JSON.stringify(msg.content));
          const incomplete = items.filter(
            (item) => item.status === "pending" || item.status === "in_progress",
          );
          if (incomplete.length > 0) {
            const titles = incomplete
              .map((item) => item.title ?? item.id ?? "unknown")
              .join(", ");
            const prompt =
              `${CONTINUATION_PREFIX} attempt ${attempt}/${MAX_CONTINUATION_RETRIES}: ` +
              `There are ${incomplete.length} incomplete task(s): ${titles}. Continue working on the next pending task.`;
            return {
              inject: prompt,
              continuation: {
                kind: "todo_continuation",
                prompt,
                attempt,
                maxAttempts: MAX_CONTINUATION_RETRIES,
              },
            };
          }
          break; // Found latest todo_write, all items complete
        }
      }
      return undefined;
    },
  };
}

function continuationAttempt(prompt: string): number {
  const match = prompt.trim().match(/^\[Todo Continuation\]\s+attempt\s+(\d+)\/\d+:/i);
  if (match) return Number.parseInt(match[1], 10) || 0;
  return prompt.trim().startsWith(CONTINUATION_PREFIX) ? 1 : 0;
}
