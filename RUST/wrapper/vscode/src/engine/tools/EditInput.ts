/**
 * Alias table for the executor path, named so it can be compared.
 *
 * The provider boundary (`toolCallBridge.ARGUMENT_ALIASES`) keeps its own,
 * larger table on purpose — it repairs calls recovered from model *text*, and
 * applying that table to structured `tool_calls` would change behaviour
 * (GUI_Plan 44 T3/D-4). Two tables expressing the same intent can drift apart
 * without anything noticing, which is how the 2026-08-07 defect happened, so
 * `test/tool-input-key-casing.test.ts` now asserts this one is a subset of
 * that one (GUI_Plan 44 감사 G-5). It is a literal rather than an inline
 * argument only so that check has something to read.
 */
export const EXECUTOR_ARGUMENT_ALIASES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  bash: { cmd: "command", shell_command: "command" },
  read_file: { file_path: "path", filepath: "path" },
  write_file: { file_path: "path", filepath: "path" },
  edit_file: { file_path: "path", filepath: "path", old_string: "search", new_string: "replace" },
};

export function normalizeEditInput(toolName: string, input: unknown): unknown {
  if (!input || typeof input !== "object" || Array.isArray(input)) return input;
  const record = input as Record<string, unknown>;
  const table = EXECUTOR_ARGUMENT_ALIASES[toolName];
  if (table) return alias(record, table);
  // Plan 125 (R-06): normalizeToolInput() snake_cases every top-level key, so the schema-declared
  // `maxPhases` always arrived as `max_phases` and the handler's `args.maxPhases` read undefined —
  // a model-supplied phase ceiling was silently ignored. Restore the declared spelling.
  // Plan 125 (R-02): weak local models routinely emit `phases` as a JSON *string* or an object map
  // instead of an array; the schema then hard-rejected the call with "phases must be array" before
  // the handler ever ran, burning a decomposition turn per attempt. Coerce the two shapes that carry
  // the same information, and leave anything else untouched so genuinely bad input still fails.
  if (toolName === "plan_decompose") return coerceDecomposePhases(alias(record, { max_phases: "maxPhases" }));
  return input;
}

function coerceDecomposePhases(record: Record<string, unknown>): Record<string, unknown> {
  const phases = record.phases;
  if (phases === undefined || Array.isArray(phases)) return record;
  if (typeof phases === "string") {
    let parsed: unknown;
    try {
      parsed = JSON.parse(phases);
    } catch {
      return record; // not JSON at all — let schema validation report it
    }
    if (Array.isArray(parsed)) return { ...record, phases: parsed };
    // Some models wrap the array back in the tool's own envelope: phases: '{"phases":[…]}'.
    const inner = parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>).phases : undefined;
    return Array.isArray(inner) ? { ...record, phases: inner } : record;
  }
  // An object map keyed by phase id ({ "p1": {…}, "p2": {…} }) carries an ordered list in its values.
  if (phases && typeof phases === "object") {
    const values = Object.values(phases as Record<string, unknown>);
    if (values.length > 0 && values.every((value) => !!value && typeof value === "object")) {
      return { ...record, phases: values };
    }
  }
  return record;
}

function alias(input: Record<string, unknown>, aliases: Record<string, string>): Record<string, unknown> {
  const out = { ...input };
  for (const [from, to] of Object.entries(aliases)) {
    // Reject conflicting aliases instead of silently dropping the alias value. Previously
    // `{ command: "ls", cmd: "pwd" }` would silently keep only `command`, leaving the user
    // to debug why `cmd` was ignored.
    if (out[to] !== undefined && out[from] !== undefined && out[to] !== out[from]) {
      throw new Error(`Conflicting tool input aliases: "${from}" and "${to}" both provided with different values`);
    }
    if (out[to] === undefined && out[from] !== undefined) out[to] = out[from];
    if (from in out) delete out[from];
  }
  return out;
}
