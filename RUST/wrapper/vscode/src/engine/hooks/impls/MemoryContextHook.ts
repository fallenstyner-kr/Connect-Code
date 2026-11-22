import type { ConnectHook, UserPromptSubmitContext, LifecycleHookContext, HookResult } from "../types.js";
import { NotepadStore } from "../../runtime/NotepadStore.js";
import { ProjectMemoryStore } from "../../runtime/ProjectMemoryStore.js";

const MAX_INJECT_BYTES = 4000;

/**
 * Plan 55 §3.1/§3.2 — inject Notepad and ProjectMemory snapshots into the conversation on prompt
 * submit and preCompact. Priority notes and directives appear first; manual notes trail. The inject
 * is capped at MAX_INJECT_BYTES to avoid crowding the context window. Secret redaction is applied
 * by the store's render() methods (no raw token values stored there).
 */
async function buildMemoryInject(workspaceRoot: string): Promise<string | undefined> {
  const [notepad, projectMemory] = await Promise.all([
    new NotepadStore(workspaceRoot).render().catch(() => null),
    new ProjectMemoryStore(workspaceRoot).render().catch(() => null),
  ]);
  const parts: string[] = [];
  /*
   * 빈 노트패드는 싣지 않는다 (2026-09-30 종합 QA, BUG-013).
   *
   * `render()` 는 비어 있어도 `# Notepad / ## Priority - (empty) …` 템플릿을 돌려주므로 `trim()` 검사는 늘
   * 통과했고, 노트를 한 번도 쓰지 않은 작업공간에서도 매 턴 108자가 실렸다. 프로젝트 메모리 쪽과 같은 규칙이다 —
   * 실제 항목이 하나라도 있을 때만. OMC 호환 파일이 붙어 있으면(그 내용은 우리 템플릿이 아니다) 그대로 싣는다.
   */
  const hasNotepadContent = notepad
    ? notepad.includes("## OMC compat") || notepad.split("\n").some((l) => l.startsWith("- ") && l.trim() !== "- (empty)")
    : false;
  if (notepad && notepad.trim() && hasNotepadContent) parts.push(`## Notepad\n${notepad}`);
  // ProjectMemoryStore renders "- (none)" for each empty section; only inject when at least one
  // real bullet exists (a partial store — e.g. directives set, notes empty — must still inject).
  const hasMemoryContent = projectMemory?.split("\n").some((l) => l.startsWith("- ") && l.trim() !== "- (none)");
  if (projectMemory && hasMemoryContent) parts.push(projectMemory);
  if (parts.length === 0) return undefined;
  const joined = parts.join("\n\n");
  return joined.length > MAX_INJECT_BYTES ? joined.slice(0, MAX_INJECT_BYTES) + "\n…(memory truncated)" : joined;
}

export function createMemoryContextHook(workspaceRoot: string): ConnectHook<UserPromptSubmitContext> {
  return {
    id: "memory-context",
    event: "userPromptSubmit",
    run: async (_ctx: UserPromptSubmitContext): Promise<HookResult | undefined> => {
      const inject = await buildMemoryInject(workspaceRoot);
      // Plan 167 F-03: 송신 전 게이트가 넘칠 때 retrieval 다음으로 뺄 수 있는 항목.
      return inject ? { inject, injectKind: "memory" } : undefined;
    },
  };
}

export function createMemoryPreCompactHook(workspaceRoot: string): ConnectHook<LifecycleHookContext> {
  return {
    id: "memory-precompact",
    event: "preCompact",
    run: async (_ctx: LifecycleHookContext): Promise<HookResult | undefined> => {
      const inject = await buildMemoryInject(workspaceRoot);
      return inject ? { inject } : undefined;
    },
  };
}
