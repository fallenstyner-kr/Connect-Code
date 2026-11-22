export { HookRegistry } from "./HookRegistry.js";
export { HookExecutor } from "./HookExecutor.js";
export type { HookEventType, HookContext, UserPromptSubmitContext, PreToolUseContext, PostToolUseContext, StopContext, LifecycleHookContext, HookResult, ConnectHook } from "./types.js";

import type { ConnectSettings } from "../../config/schema.js";
import { HookRegistry } from "./HookRegistry.js";
import { HookExecutor } from "./HookExecutor.js";
import { createContextInjectionHook } from "./impls/ContextInjectionHook.js";
import { editErrorRecoveryHook } from "./impls/EditErrorRecoveryHook.js";
import { createEmptyResponseRecoveryHook } from "./impls/EmptyResponseRecoveryHook.js";
import { createIncompleteResponseRecoveryHook } from "./impls/IncompleteResponseRecoveryHook.js";
import { createRulesInjectorHook } from "./impls/RulesInjectorHook.js";
import { createTodoContinuationHook } from "./impls/TodoContinuationHook.js";
import { createToolOutputTruncatorHook } from "./impls/ToolOutputTruncatorHook.js";
import { createThinkModeHook } from "./impls/ThinkModeHook.js";
import { createMemoryContextHook, createMemoryPreCompactHook } from "./impls/MemoryContextHook.js";
import { createSecondBrainContextHook, createSecondBrainCaptureHook, createSecondBrainSessionStartHook, createSecondBrainSessionEndHook } from "./impls/SecondBrainHooks.js";
import { createRunHistoryContextHook } from "./impls/RunHistoryContextHook.js";
import { memoryLogFile } from "../runtime/MemoryLogPath.js";
import { ContextStoreHandle, type ContextStoreHostInfo } from "../contextStore/ContextStoreHost.js";

export function createDefaultHookRegistry(settings: ConnectSettings, workspaceRoot: string): HookRegistry {
  const registry = new HookRegistry();
  if (settings.hooks.contextInjection.enabled) {
    registry.register(createContextInjectionHook(settings, workspaceRoot));
    registry.register(createRulesInjectorHook(workspaceRoot, settings.hooks.contextInjection.maxCharsPerFile));
  }
  if (settings.hooks.toolOutputTruncator.enabled) {
    registry.register(createToolOutputTruncatorHook(settings));
  }
  registry.register(editErrorRecoveryHook);
  registry.register(createTodoContinuationHook());
  registry.register(createEmptyResponseRecoveryHook());
  registry.register(createIncompleteResponseRecoveryHook());
  if (settings.hooks.thinkMode.enabled) {
    registry.register(createThinkModeHook(settings));
  }
  // P1-1: Notepad/ProjectMemory context injection (Plan 55 §3.1/§3.2). Always-on; stores return
  // empty when no entries exist, so the hook is a no-op when memory is empty.
  registry.register(createMemoryContextHook(workspaceRoot));
  registry.register(createMemoryPreCompactHook(workspaceRoot));
  // Plan 13: Second Brain wiki capture + context injection. Hooks read live settings per run and
  // no-op unless secondBrain.enabled is true (master switch stays off by default).
  if (settings.secondBrain.enabled) {
    registry.register(createSecondBrainContextHook());
    registry.register(createSecondBrainCaptureHook());
    registry.register(createSecondBrainSessionStartHook());
    registry.register(createSecondBrainSessionEndHook());
  }
  // Plan 115 (R-3): past-run recall — explicit run ID or retrospective-keyword prompts get a digest
  // of that run auto-injected. Independently gated so a user can keep long-term memory.md writing on
  // while turning off the auto-inject specifically.
  if (settings.memory.enabled && settings.memory.recall.autoInjectEnabled) {
    registry.register(createRunHistoryContextHook({
      workspaceRoot,
      memoryPath: memoryLogFile(workspaceRoot, settings.memory.longTerm.path).file, // 4차 QA Q4-03~05: 기록 쪽과 같은 판정
      autoInjectEnabled: true,
      maxInjectBytes: settings.memory.recall.maxInjectBytes,
    }));
  }
  return registry;
}

/**
 * Plan 55 §6: fire a session-lifecycle hook event (sessionStart/sessionEnd) at a host entry point.
 * Dispatches to any registered lifecycle hooks and records sessionEnd to the local notification sink.
 * Best-effort — never throws, so session startup/teardown is never broken by a hook.
 *
 * Plan 171 §6.3: `sessionId` (5th, optional) names the chat session; hooks see it in `LifecycleHookContext.sessionId`. On `sessionEnd`
 * with a session id and the session journal on (`contextStore.enabled` + `contextStore.journal.enabled`, both off by default), a
 * `session-end` checkpoint is written when the state changed since the last one. Without a session id no checkpoint is written.
 * `journal` (6th, optional) carries the host's store info (worker runs pass `disabledByCliFlag`).
 */
export async function runSessionLifecycle(
  workspaceRoot: string,
  settings: ConnectSettings,
  event: "sessionStart" | "sessionEnd",
  runId = "session",
  sessionId?: string,
  journal: { contextStoreHost?: ContextStoreHostInfo; workspaceExplicit?: boolean } = {},
): Promise<void> {
  try {
    const registry = createDefaultHookRegistry(settings, workspaceRoot);
    await new HookExecutor(registry).runLifecycle({ runId, settings, event, workspaceRoot, ...(sessionId ? { sessionId } : {}) }, () => {});
    if (event === "sessionEnd") {
      const { NotificationStore } = await import("../runtime/NotificationStore.js");
      await new NotificationStore(workspaceRoot).record("session-end", "session ended");
      if (sessionId && settings.contextStore?.enabled && settings.contextStore.journal?.enabled) {
        await writeSessionEndCheckpoint(workspaceRoot, settings, sessionId, journal);
      }
    }
  } catch {
    // Lifecycle dispatch must never break the host session.
  }
}

/** session-end 체크포인트(Plan 171 §6.3) — 상태가 직전과 같으면 만들지 않는다. 실패는 삼킨다. */
async function writeSessionEndCheckpoint(workspaceRoot: string, settings: ConnectSettings, sessionId: string, options: { contextStoreHost?: ContextStoreHostInfo; workspaceExplicit?: boolean }): Promise<void> {
  if (options.contextStoreHost?.disabledByCliFlag) return;
  const handle = new ContextStoreHandle({
    settings: settings.contextStore,
    workspaceRoot,
    ...(options.workspaceExplicit !== undefined ? { workspaceExplicit: options.workspaceExplicit } : {}),
    ...options.contextStoreHost,
  });
  const journal = handle.journal();
  if (!journal) return;
  await journal.checkpoint(sessionId, "session-end", {
    render: { budgetBytes: settings.contextStore?.resume?.maxBytes ?? 3_072, searchVisible: false, restoreVisible: false },
  });
}
