import { writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { ConnectHook, UserPromptSubmitContext, StopContext, LifecycleHookContext, HookResult } from "../types.js";
import type { ChatMessage } from "../../../providers/types.js";
import { OkfVaultStore, resolveBrainPath, looksLikeOrchestrationNarration } from "../../runtime/OkfVaultStore.js";
import { BRAIN_CONTEXT_END, BRAIN_CONTEXT_HEADER, renderVaultContext } from "../../runtime/VaultIndexRetriever.js";
import { renderGraphSummary } from "../../runtime/BrainGraph.js";
import { stripReadChunkHeader } from "../../tools/impls/baseTools.js";
import { safeDiagnosticWrite } from "../../runtime/StreamWriteDeadline.js";

const MAX_INJECT_BYTES = 3000;
/** Skip trivially short answers ("done", confirmations) — they have no wiki value and would flood the vault. */
const MIN_CAPTURE_CHARS = 80;
/** Maximum files to auto-index per run — prevents flooding from read-heavy runs. */
const MAX_AUTO_INDEX_FILES = 10;

/** Plan 69 (SB-1): orchestration-internal runs (plan decomposition / per-phase execution) produce
 * machine-facing narration, not user knowledge. Injecting prior brain notes into them makes weak
 * models parrot stale content (an old decomposition reappears across new objectives), and capturing
 * their output pollutes the vault and feeds the parrot loop. Skip both for these run purposes. */
function isOrchestrationInternalRun(runPurpose: string | undefined): boolean {
  // F-4 (Plan 105): goal/ralph iterations added — they are verification/orchestration turns, not user
  // knowledge, but previously ran as "normal" and were both injected into and captured from.
  return runPurpose === "plan-decomposition" || runPurpose === "plan-phase" || runPurpose === "ambiguity-gate" || runPurpose === "goal-iteration";
}

/**
 * F-5 (Plan 105): remove a quoted copy of the injected brain-context block from an answer before
 * capturing it. The block (from BRAIN_CONTEXT_HEADER to BRAIN_CONTEXT_END) is retrieval output, not new
 * knowledge — re-capturing it turns injection into self-reinforcement. Plan 108 (P0-1): prefer the
 * explicit end marker over the older "next H2 heading" heuristic — a note snippet can itself contain a
 * "##" heading, which previously made the strip stop early and leave the rest of an echoed block (with
 * its stale Q&A) in the captured answer. The H2 heuristic remains as a fallback for a truncated block
 * (the "…(brain context truncated)" cutoff can slice the end marker away).
 */
export function stripInjectedBrainContext(text: string): string {
  const idx = text.indexOf(BRAIN_CONTEXT_HEADER);
  if (idx < 0) return text;
  const after = text.slice(idx + BRAIN_CONTEXT_HEADER.length);
  const endIdx = after.indexOf(BRAIN_CONTEXT_END);
  if (endIdx >= 0) {
    const remainder = after.slice(endIdx + BRAIN_CONTEXT_END.length);
    return `${text.slice(0, idx)}${remainder}`.trim();
  }
  const next = after.search(/^##\s+/m);
  const remainder = next >= 0 ? after.slice(next) : "";
  return `${text.slice(0, idx)}${remainder}`.trim();
}

/**
 * Plan 13 — Second Brain runtime hooks (registered for VSIX and CLI via the shared hook registry).
 *
 * Context hook: on userPromptSubmit, retrieve relevant concepts from the vault (per
 * secondBrain.retrieval.mode — vectorless index-guided by default) and inject them so the agent
 * starts with prior knowledge. Gated on secondBrain.enabled AND secondBrain.contextInjectEnabled
 * (read live from ctx.settings so toggling takes effect per run).
 *
 * Capture hook: on stop, persist the verbatim question+answer to the RAW layer (no LLM, no
 * vectorization). Concept/entity pages are compiled later in a batch (OpenKbCompiler) at session end.
 * Gated on secondBrain.enabled AND secondBrain.captureTaskData; only successful final answers are
 * captured. Both hooks are best-effort and never throw into the runtime path.
 */
export function createSecondBrainContextHook(): ConnectHook<UserPromptSubmitContext> {
  return {
    id: "second-brain-context",
    event: "userPromptSubmit",
    run: async (ctx: UserPromptSubmitContext): Promise<HookResult | undefined> => {
      const brain = ctx.settings.secondBrain;
      if (!brain.enabled || !brain.contextInjectEnabled) return undefined;
      // SB-1: never inject brain context into orchestration-internal runs (decompose/phase).
      if (isOrchestrationInternalRun(ctx.runPurpose)) return undefined;
      try {
        const inject = await renderVaultContext(new OkfVaultStore(brain), ctx.prompt, brain.retrieval, MAX_INJECT_BYTES);
        // Plan 167 F-03: 검색 발췌 — 송신 전 게이트가 넘칠 때 먼저 뺄 수 있는 항목.
        return inject ? { inject, injectKind: "retrieval" } : undefined;
      } catch {
        return undefined;
      }
    },
  };
}

export function createSecondBrainCaptureHook(): ConnectHook<StopContext> {
  return {
    id: "second-brain-capture",
    event: "stop",
    run: async (ctx: StopContext): Promise<HookResult | undefined> => {
      const brain = ctx.settings.secondBrain;
      if (!brain.enabled || !brain.captureTaskData) return undefined;
      // F-5 (Plan 105): drop any quoted copy of the injected brain-context block BEFORE the length
      // gate and storage — an answer that is mostly echoed retrieval output has no new knowledge, and
      // storing the echo would feed the inject→capture reinforcement loop.
      const answerText = stripInjectedBrainContext(ctx.text);
      if (ctx.stopReason !== "final_answer" || answerText.trim().length < MIN_CAPTURE_CHARS) return undefined;
      // SB-1: do not capture orchestration-internal narration (decompose/phase) — it is not user
      // knowledge and feeds the inject→parrot loop.
      if (isOrchestrationInternalRun(ctx.runPurpose)) return undefined;
      // SB-2 (Plan 85 W-2): the original "zero tool calls in the whole session → skip" gate also
      // discarded pure knowledge Q&A (a plain question answered with no tool use), which is the
      // highest-value case for the brain. Narration is now caught directly on the answer text with
      // the same heuristic /brain cleanup uses, so genuine no-tool answers are captured while
      // orchestration narration (plan decomposition / phase execution the model parroted) is not.
      if (looksLikeOrchestrationNarration(answerText)) {
        // Plan 108 (P1-1): this is the "surprising" skip — a real, final answer that the narration
        // heuristic misclassified. Surface it (unlike the routine skips above, which fire on nearly
        // every orchestration-internal turn and would flood the status stream if emitted).
        ctx.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: "[brain] answer skipped (looked like orchestration narration, not user knowledge)" });
        return undefined;
      }

      // Store the verbatim Q&A to the raw layer immediately — no LLM, no vectorization here (those run
      // later in the session-end compile batch). Disk-only and fast, but use the background sink when
      // present so the (possibly multi-file) writes never delay run() completion.
      const task = async (): Promise<void> => {
        const store = new OkfVaultStore(brain);
        try {
          await store.captureRaw({ answer: answerText, question: ctx.prompt, sessionId: ctx.sessionId });
          // Plan 108 (P1-1): confirm the capture actually happened — previously the only feedback was
          // silence (indistinguishable from a skipped/failed capture).
          ctx.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: "[brain] captured raw note" });
        } catch (err) {
          // Capture must never break a finishing run, but surface the reason for diagnosability.
          const reason = err instanceof Error ? err.message : String(err);
          safeDiagnosticWrite(process.stderr, `[brain] raw capture failed: ${reason}\n`);
          ctx.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[brain] raw capture failed: ${reason}` });
        }
        if (brain.autoIndexUsedFiles) {
          const files = extractReadFiles(ctx.sessionMessages);
          for (const { filePath, content } of files.slice(0, MAX_AUTO_INDEX_FILES)) {
            try {
              const name = path.basename(filePath);
              const ext = name.includes(".") ? name.split(".").pop()! : "";
              const answer = `# ${name}\n\nPath: \`${filePath}\`\n\n\`\`\`${ext}\n${content}\n\`\`\``;
              await store.captureRaw({ answer, question: `Used during: ${ctx.prompt}`, sessionId: ctx.sessionId });
            } catch {
              // Best-effort; never interrupt post-run cleanup.
            }
          }
        }
      };

      if (ctx.registerBackgroundTask) {
        ctx.registerBackgroundTask(task());
        return undefined;
      }
      await task();
      return undefined;
    },
  };
}

/**
 * Session-start hook (Plan 108 P1-2): one-time, idempotent migration of the pre-Plan-90 `notes/`
 * directory into the OKF vault (`concepts/`). `OkfVaultStore.migrateToOkfVault()` is non-destructive
 * (never deletes `notes/`, skips files already migrated), so running it on every session start is
 * cheap and safe — without this, legacy notes written before Plan 90 were invisible to search/inject
 * forever unless the user remembered to run `/brain migrate` themselves. Best-effort.
 */
export function createSecondBrainSessionStartHook(): ConnectHook<LifecycleHookContext> {
  return {
    id: "second-brain-session-start",
    event: "sessionStart",
    run: async (ctx: LifecycleHookContext): Promise<HookResult | undefined> => {
      const brain = ctx.settings.secondBrain;
      if (!brain.enabled) return undefined;
      try {
        const store = new OkfVaultStore(brain);
        const result = await store.migrateToOkfVault();
        // 2026-10-15: then port v0.1 frontmatter to OKF v0.2 (`timestamp` → `generated`). Same contract
        // as above — idempotent, one line per file, body untouched — so every session start is safe.
        const ported = await store.migrateToOkfV02();
        if ((result.migrated > 0 || ported.migrated > 0) && ctx.workspaceRoot) {
          const { NotificationStore } = await import("../../runtime/NotificationStore.js");
          const parts = [
            result.migrated > 0 ? `migrated ${result.migrated} legacy note(s) from notes/ into concepts/` : "",
            ported.migrated > 0 ? `ported ${ported.migrated} note(s) to OKF v0.2` : "",
          ].filter(Boolean);
          await new NotificationStore(ctx.workspaceRoot)
            .record("background-task-complete", `Second Brain: ${parts.join("; ")}.`, ["brain-migrate"])
            .catch(() => undefined);
        }
      } catch {
        // Best-effort — must never break session startup.
      }
      return undefined;
    },
  };
}

/**
 * Session-end hook: build the wiki-link graph and write a lightweight summary to
 * `{brainPath}/graph-summary.md`. Runs link-only (no semantic) for speed. Best-effort —
 * never throws into the session teardown path.
 */
export function createSecondBrainSessionEndHook(): ConnectHook<LifecycleHookContext> {
  return {
    id: "second-brain-session-end",
    event: "sessionEnd",
    run: async (ctx: LifecycleHookContext): Promise<HookResult | undefined> => {
      const brain = ctx.settings.secondBrain;
      if (!brain.enabled) return undefined;
      try {
        const store = new OkfVaultStore(brain);
        const graph = await store.graphify({ semantic: false });
        if (graph.nodes.length === 0) return undefined;
        const summary = renderGraphSummary(graph);
        const ts = new Date().toISOString().replace("T", " ").slice(0, 19);
        const summaryPath = path.join(resolveBrainPath(brain), "graph-summary.md");
        await writeFile(summaryPath, `# Brain Graph Summary\n\nUpdated: ${ts}\n\n${summary}\n`, "utf8");
      } catch {
        // Best-effort — never break session teardown.
      }
      return undefined;
    },
  };
}

/**
 * Extract unique files that were read by the agent during the session. Matches assistant tool calls
 * with name "read_file" to their tool-result messages by toolCallId so the actual file content is
 * available for indexing without re-reading from disk.
 */
function extractReadFiles(messages: ChatMessage[]): Array<{ filePath: string; content: string }> {
  // Build toolCallId → result content map from tool-result messages.
  const toolResults = new Map<string, string>();
  for (const msg of messages) {
    if (msg.role === "tool" && msg.toolCallId) toolResults.set(msg.toolCallId, msg.content);
  }
  const seen = new Set<string>();
  const files: Array<{ filePath: string; content: string }> = [];
  for (const msg of messages) {
    if (msg.role !== "assistant" || !msg.toolCalls) continue;
    for (const tc of msg.toolCalls) {
      if (tc.name !== "read_file") continue;
      const input = tc.input as Record<string, unknown>;
      const filePath = typeof input?.path === "string" ? input.path : undefined;
      if (!filePath || seen.has(filePath)) continue;
      seen.add(filePath);
      // ConversationRuntime stores tool results as JSON.stringify(result.result); parse back to string.
      // Skip error objects (read_file failure returns { error: "..." }) and non-string values.
      const raw = toolResults.get(tc.id);
      if (!raw) continue;
      let content: string;
      try {
        const parsed = JSON.parse(raw);
        if (typeof parsed !== "string" || parsed.trim().length === 0) continue;
        // read_file may now return a chunk header for large files — strip it so the indexed note holds
        // clean file content, not the "call read_file again" paging instruction.
        content = stripReadChunkHeader(parsed);
      } catch {
        continue;
      }
      files.push({ filePath, content });
    }
  }
  return files;
}
