/**
 * Plan 52 §3.2 — non-interactive environment detection. Decides whether a permission prompt can
 * actually reach a human: CI, piped/headless stdin (no TTY), JSON output mode, and delegated
 * background workers cannot answer questions. Hosts use this with
 * `permissions.nonInteractive.defaultAction` to pick a deterministic prompt-safe behavior.
 */
export interface NonInteractiveEnvironment {
  interactive: boolean;
  /** Which signals marked the environment non-interactive (empty when interactive). */
  signals: string[];
}

export function detectNonInteractiveEnvironment(options?: {
  env?: Record<string, string | undefined>;
  stdinIsTTY?: boolean;
  json?: boolean;
  backgroundWorker?: boolean;
}): NonInteractiveEnvironment {
  const env = options?.env ?? process.env;
  const stdinIsTTY = options?.stdinIsTTY ?? Boolean(process.stdin.isTTY);
  const signals: string[] = [];
  if (env.CI && env.CI !== "false" && env.CI !== "0") signals.push("ci");
  if (!stdinIsTTY) signals.push("no-tty");
  if (options?.json) signals.push("json-output");
  if (options?.backgroundWorker || env.CONNECT_BACKGROUND_WORKER === "1") signals.push("background-worker");
  return { interactive: signals.length === 0, signals };
}
