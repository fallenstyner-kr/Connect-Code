/**
 * The one place that says what a raw tool call becomes (GUI_Plan 44 T3).
 *
 * Three transformations have to happen in one specific order, and until now
 * that order lived as a nested expression inside `ToolExecutor.execute` with
 * each step defined in a different file. The order *is* the contract, and two
 * defects have already come out of the gap between the steps:
 *
 *  - Plan 125 (R-06): `plan_decompose.maxPhases` arrived as `max_phases` and the
 *    handler read undefined. Patched by hand for that one field.
 *  - 2026-08-07: every camelCase-declared field had the same problem — 14 of
 *    them, including `edit_file.replaceAll`, whose own description tells the
 *    model to send it. Found only by running a real local model.
 *
 * Both were invisible because no single function claimed responsibility for
 * "what the handler finally sees".
 *
 * ## Not merged with the provider boundary, on purpose
 *
 * `normalizeProviderToolInput` (`src/providers/toolCallBridge.ts`) runs earlier,
 * when a tool call is recovered from model *text* rather than from a structured
 * `tool_calls` field, and applies its own per-tool alias table. Folding it in
 * here would apply those aliases to structured calls too — a real behaviour
 * change, not a move — so the two stay separate and this comment is the map
 * between them.
 */

import type { JsonSchema } from "./specs.js";
import { normalizeToolInput, normalizeToolName, restoreSchemaKeyCasing } from "./ToolName.js";
import { normalizeEditInput } from "./EditInput.js";

export interface NormalizedToolCall {
  /** Canonical registry name: aliases and casing resolved. */
  name: string;
  /** What the tool implementation will receive. */
  input: unknown;
}

/**
 * Resolve a raw call into the name the registry knows and the input the handler expects.
 *
 * `schemaFor` is a lookup rather than a schema because the name has to be
 * canonical before the tool can be found, and the schema is needed to undo
 * snake_casing for the fields a spec declares in another spelling.
 */
export function normalizeToolCall(
  rawName: string,
  rawInput: unknown,
  schemaFor: (normalizedName: string) => JsonSchema | undefined,
): NormalizedToolCall {
  const name = normalizeToolName(rawName);
  // 1. every top-level key to snake_case, so `filePath` and `file_path` meet;
  // 2. per-tool aliases (`cmd` → `command`, `old_string` → `search`);
  // 3. back to the spelling the schema declares, for the fields where those
  //    two differ — without this, such a field can never arrive at all.
  const input = restoreSchemaKeyCasing(schemaFor(name), normalizeEditInput(name, normalizeToolInput(rawInput)));
  return { name, input };
}
