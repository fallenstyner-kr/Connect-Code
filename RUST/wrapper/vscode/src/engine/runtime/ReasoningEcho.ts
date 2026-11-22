/** Bounded, secret-redacted strict-provider echo cache, separate from conversation messages.
 * Log contract: no logging. Only the session's optional cache is persisted; ledger/search/summary
 * inputs never contain it. Unknown scopes or stale tool IDs are discarded, never guessed.
 */
import type { ChatMessage, ReasoningEchoRecord } from "../../providers/types.js";
import { redactSecretValues } from "./LogRedaction.js";

export const ECHO_MAX_ENTRIES = 64;
export const ECHO_MAX_TEXT_CHARS = 64000;
export const ECHO_MAX_TOTAL_CHARS = 512000;

export function readReasoningEcho(value: unknown, messages: readonly ChatMessage[]): ReasoningEchoRecord[] {
  if (!Array.isArray(value)) return [];
  const ids = new Set(messages.flatMap(message => message.role === "assistant" ? (message.toolCalls ?? []).map(call => call.id) : []));
  const result: ReasoningEchoRecord[] = [];
  let chars = 0;
  const seen = new Set<string>();
  for (const item of value.slice(-ECHO_MAX_ENTRIES).reverse()) {
    if (!item || typeof item !== "object" || typeof item.scope !== "string" || !/^[a-f0-9]{64}$/.test(item.scope)
      || typeof item.toolCallId !== "string" || item.toolCallId.length > 256 || !ids.has(item.toolCallId)
      || typeof item.text !== "string" || !item.text.trim() || item.text.length > ECHO_MAX_TEXT_CHARS) continue;
    const key = `${item.scope}\0${item.toolCallId}`;
    if (seen.has(key)) continue;
    const text = redactSecretValues(item.text);
    if (chars + text.length > ECHO_MAX_TOTAL_CHARS) continue;
    chars += text.length; seen.add(key);
    result.push({ scope: item.scope, toolCallId: item.toolCallId, text });
  }
  return result.reverse();
}

export function mergeReasoningEcho(previous: unknown, scope: string, current: ReadonlyMap<string, string>, messages: readonly ChatMessage[]): ReasoningEchoRecord[] {
  const existing = readReasoningEcho(previous, messages);
  const entries = [...current].map(([toolCallId, text]) => ({ scope, toolCallId, text: text.slice(0, ECHO_MAX_TEXT_CHARS) }));
  return readReasoningEcho([...existing, ...entries], messages);
}
