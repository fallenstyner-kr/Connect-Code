/**
 * Fill the identifiers a Cowork run already owns before a tool call is executed.
 *
 * The measured defect (`Report/cowork-document-ai-error-analysis-2026-08-07.md`):
 * every document and image tool declared `projectId` and `artifactId` as
 * required, so a run ended on
 *
 *   Invalid cowork_document_read_outline input: projectId is required; artifactId is required
 *
 * before it read a single line, and the model retried into the same wall until
 * the run failed.
 *
 * Those values were never the model's to supply. `createCoworkTools` closes over
 * the run context that already holds them and used the model's copy only to
 * assert it matched (`ensureProject`). A field whose sole accepted value is one
 * the caller already has carries no information — it can only subtract, because
 * the model either echoes it exactly or the call dies. That is a poor trade at
 * any model size and a losing one on a small local model, which is where it was
 * observed.
 *
 * So the run fills them and the schemas stop demanding them. A value the model
 * *did* supply is left untouched: the scope assertions downstream still have to
 * mean something, and silently rewriting a mismatched `projectId` into the
 * current one would turn a rejected cross-project reach into a successful read.
 */

import type { ToolImplementation, ToolSpec } from "../../specs.js";

/** The identifiers a Cowork run owns and can supply on the model's behalf. */
export interface CoworkToolContextValues {
  projectId: string;
  artifactId?: string;
  taskId?: string;
  baseRevisionId?: string;
}

/**
 * Field names filled from the run context.
 *
 * Deliberately closed. Anything outside this list — `nodeIds`, `query`,
 * `summary`, `operations`, `prompt` — is a real model input, and defaulting one
 * would be inventing the user's request rather than completing the call.
 */
export const COWORK_RUN_OWNED_FIELDS = ["projectId", "artifactId", "taskId", "baseRevisionId"] as const;

type RunOwnedField = (typeof COWORK_RUN_OWNED_FIELDS)[number];

/** An empty string is treated as absent: a model that emits one has not answered either. */
function supplied(value: unknown): boolean {
  if (value === undefined || value === null) return false;
  return typeof value === "string" ? value.length > 0 : true;
}

/**
 * Return the tool input with run-owned identifiers filled in where missing.
 *
 * Only fields the spec actually declares are filled, so a tool that takes no
 * `artifactId` does not acquire a stray one. The input is copied rather than
 * mutated — the caller's object is also what the timeline recorded.
 */
export function applyCoworkContextDefaults(
  spec: ToolSpec,
  input: unknown,
  values: CoworkToolContextValues,
): Record<string, unknown> {
  const filled: Record<string, unknown> = input && typeof input === "object" && !Array.isArray(input)
    ? { ...(input as Record<string, unknown>) }
    : {};
  const schema = spec.inputSchema;
  const properties = schema.properties && typeof schema.properties === "object" && !Array.isArray(schema.properties)
    ? (schema.properties as Record<string, unknown>)
    : {};

  for (const field of COWORK_RUN_OWNED_FIELDS) {
    if (!(field in properties)) continue;
    if (supplied(filled[field])) continue;
    const value = values[field as RunOwnedField];
    if (typeof value === "string" && value.length > 0) filled[field] = value;
  }
  return filled;
}

/**
 * Wrap a run's Cowork tools so every call is completed from the run context.
 *
 * Lives here rather than in the desktop host so the wrapping a run actually
 * uses is the wrapping a test can execute — a copy of these three lines in a
 * test would pass even if the host had wired its own copy wrongly.
 */
export function withCoworkContextDefaults(
  tools: readonly ToolImplementation[],
  values: CoworkToolContextValues,
): ToolImplementation[] {
  return tools.map((tool) => ({
    ...tool,
    execute: (raw, toolContext) => tool.execute(applyCoworkContextDefaults(tool.spec, raw, values), toolContext),
  }));
}
