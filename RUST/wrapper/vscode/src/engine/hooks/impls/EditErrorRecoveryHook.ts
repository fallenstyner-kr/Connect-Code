import type { HookResult, PostToolUseContext, ConnectHook } from "../types.js";

const EDIT_TOOLS = new Set(["edit_file", "patch_file"]);

function extractErrorMessage(result: unknown): string {
  if (typeof result === "string") return result;
  if (result && typeof result === "object") {
    const r = result as Record<string, unknown>;
    return typeof r.error === "string" ? r.error : typeof r.message === "string" ? r.message : JSON.stringify(result).slice(0, 500);
  }
  return String(result);
}

export const editErrorRecoveryHook: ConnectHook<PostToolUseContext> = {
  id: "edit-error-recovery",
  event: "postToolUse",
  async run(ctx: PostToolUseContext): Promise<HookResult | undefined> {
    if (ctx.ok) return undefined;
    if (!EDIT_TOOLS.has(ctx.toolName)) return undefined;

    const errorMsg = extractErrorMessage(ctx.result);
    const input = ctx.toolInput as Record<string, unknown>;
    const path = typeof input?.path === "string" ? input.path : "the file";

    let hint: string;
    if (/old_string not found|search text not found|no match/i.test(errorMsg)) {
      hint =
        `[Edit recovery hint] The search text was not found in ${path}. ` +
        `Read the file first to get the current exact content, then retry edit_file with the correct search string. ` +
        `Ensure whitespace and indentation match exactly.`;
    } else if (/indent|whitespace|tab|space mismatch/i.test(errorMsg)) {
      hint =
        `[Edit recovery hint] Indentation/whitespace mismatch on ${path}. ` +
        `Read the file again and copy the exact leading whitespace (tabs vs spaces, depth) into your edit_file search string.`;
    } else if (/stale|conflict|out of date|modified since/i.test(errorMsg)) {
      hint =
        `[Edit recovery hint] ${path} appears stale or modified concurrently. ` +
        `Re-read the file to refresh content, then retry edit_file with the up-to-date search string.`;
    } else if (/does not exist|not found|enoent/i.test(errorMsg)) {
      hint =
        `[Edit recovery hint] ${path} does not exist. ` +
        `Use glob to find the correct file path, or write_file to create it.`;
    } else {
      // F-4 (Plan 104): do NOT recommend write_file (full rewrite) as a general fallback — that
      // recommendation is what pushed the model to reconstruct whole files from memory on repeated
      // edit failures, producing truncated/hallucinated overwrites (the "file damage" symptom). The
      // ladder is: re-read the real content, retry a corrected edit_file, then patch_file; a full
      // rewrite is a last resort ONLY immediately after a fresh read_file, never a blind fallback.
      hint =
        `[Edit recovery hint] edit_file failed on ${path}: ${errorMsg.slice(0, 300)}. ` +
        `Try, in order: (1) read_file to see the exact current content, (2) retry edit_file with a corrected search string, (3) patch_file for a structured multi-hunk change. ` +
        `Only rewrite the whole file with write_file as a last resort, and only immediately after read_file — never from memory.`;
    }

    return { inject: hint };
  },
};
