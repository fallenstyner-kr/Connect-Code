/** Log contract: pure name/input normalization; no logging or persistence. */
const ALIASES: Record<string, string> = {
  readFile: "read_file",
  writeFile: "write_file",
  edit: "edit_file",
  shell: "bash",
  // Claude-style names also emitted by Qwen textual function calls (Plan 176).
  read: "read_file",
  write: "write_file",
  todoWrite: "todo_write",
  askUserQuestion: "ask_user_question",
  // Plan 117 F-10: all-lowercase "combined" forms. `toSnakeCase` only inserts underscores at
  // case boundaries, so `readfile` (no capital) stays `readfile` and would be rejected as an unknown
  // tool. The text tool-call parser (toolCallBridge.looksLikeToolName) explicitly accepts these
  // forms, so a model emitting `readfile`/`writefile`/`todowrite`/`editfile`/`patchfile` must map to
  // the canonical name here too — otherwise the parser's intent and the executor's lookup disagree.
  readfile: "read_file",
  writefile: "write_file",
  editfile: "edit_file",
  patchfile: "patch_file",
  todowrite: "todo_write",
  askuserquestion: "ask_user_question",
};

export function toSnakeCase(value: string): string {
  return value.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`).replace(/[-\s]+/g, "_").replace(/^_+/, "");
}

export function normalizeToolName(name: string): string {
  return ALIASES[name] ?? ALIASES[toSnakeCase(name)] ?? toSnakeCase(name);
}

export function normalizeToolInput(input: unknown): unknown {
  if (!input || typeof input !== "object" || Array.isArray(input)) return input;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(input)) out[toSnakeCase(key)] = value;
  return out;
}

/**
 * Put back the spelling the schema declares, after `normalizeToolInput`.
 *
 * `normalizeToolInput` snake_cases every top-level key so that a model writing
 * `filePath` and one writing `file_path` land on the same field. The cost is
 * that a schema which *declares* a camelCase property can never be satisfied:
 * `nodeIds` always arrives as `node_ids`, the validator reports "nodeIds is
 * required", and the handler's `input.nodeIds` reads undefined no matter what
 * the model sent. Plan 125 (R-06) hit this on `plan_decompose.maxPhases` and
 * fixed it with a hand-written alias; the same defect was still live on
 * `edit_file.replaceAll` and on every Cowork document/image tool, so this
 * replaces the per-tool patch with the general rule.
 *
 * Only keys whose declared spelling differs from their snake_case form are
 * touched — that is, only keys that cannot possibly be arriving correctly
 * today. A schema that declares `task_ids` and a handler that reads `task_ids`
 * (`apply_agent_merge`) are left exactly as they are.
 *
 * Top-level only, matching `normalizeToolInput`'s own scope: nested values are
 * never snake_cased, so nothing nested needs restoring.
 */
export function restoreSchemaKeyCasing(schema: Record<string, unknown> | undefined, input: unknown): unknown {
  if (!input || typeof input !== "object" || Array.isArray(input)) return input;
  const declaredProperties = schema?.properties;
  if (!declaredProperties || typeof declaredProperties !== "object" || Array.isArray(declaredProperties)) return input;

  const record = input as Record<string, unknown>;
  let restored: Record<string, unknown> | undefined;
  for (const declared of Object.keys(declaredProperties as Record<string, unknown>)) {
    const snake = toSnakeCase(declared);
    if (snake === declared) continue;
    if (!(snake in record)) continue;
    // Never clobber a value already under the declared name.
    if (declared in record) continue;
    restored = restored ?? { ...record };
    restored[declared] = restored[snake];
    delete restored[snake];
  }
  return restored ?? input;
}
