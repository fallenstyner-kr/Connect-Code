import { createHash } from "node:crypto";
import type { RuntimeEvent } from "../runtime/MessageTypes.js";
import { createId } from "../runtime/AtomicFile.js";
import type { HookRegistry } from "./HookRegistry.js";
import type {
  HookInjectItem,
  HookResult,
  LifecycleHookContext,
  PostToolUseContext,
  PreToolUseContext,
  StopContext,
  UserPromptSubmitContext,
} from "./types.js";

const DEFAULT_HOOK_TIMEOUT_MS = 5000;
// Plan 121 §3.8 (RC-23): per-contribution byte cap and an aggregate deadline across every hook in one
// lifecycle dispatch (e.g. preCompact), on top of the existing per-hook `withTimeout`. Without these,
// a single misbehaving hook could return an unbounded inject or N slow hooks could each consume their
// full per-hook budget serially with no overall bound.
const MAX_CONTRIBUTION_BYTES = 16 * 1024;
const LIFECYCLE_AGGREGATE_TIMEOUT_MULTIPLIER = 4;

type EmitFn = (event: RuntimeEvent) => void;

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  return Promise.race([
    promise.finally(() => clearTimeout(timer)),
    new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error(`Hook timed out after ${ms}ms`)), ms);
    }),
  ]);
}

export interface PostToolUseResult {
  replaceResult?: unknown;
  injects: string[];
}

export interface StopHookResult {
  injects: string[];
  continuations: NonNullable<HookResult["continuation"]>[];
}

/** Plan 121 §3.8 (RC-23): one hook's contribution to a lifecycle dispatch, with enough provenance
 * (which hook, a stable content digest) to attribute auxiliary context instead of an anonymous
 * string. `classification` is always "auxiliary" — lifecycle hook output is background context, never
 * a user instruction (Plan 120 §8.1); this type does not itself change how callers treat the content. */
export interface HookContribution {
  hookId: string;
  contributionId: string;
  digest: string;
  content: string;
  classification: "auxiliary";
}

function contributionDigest(content: string): string {
  return createHash("sha256").update(content, "utf8").digest("hex").slice(0, 16);
}

export class HookExecutor {
  constructor(private readonly registry: HookRegistry) {}

  /** Run userPromptSubmit hooks. Returns inject strings to prepend as context. */
  /**
   * Plan 167 F-03: 주입을 **항목**으로 돌려준다 — 송신 전 예산 게이트가 넘칠 때 `retrieval` → `memory` 항목 하나씩만 뺄 수 있게.
   * 종류를 말하지 않은 훅은 `other` 다(게이트가 빼지 않는다 — 종전과 같은 바이트로 주입된다).
   */
  async runUserPromptSubmit(ctx: UserPromptSubmitContext, emit: EmitFn): Promise<HookInjectItem[]> {
    const hooks = this.registry.getByEvent<UserPromptSubmitContext>("userPromptSubmit");
    const injects: HookInjectItem[] = [];
    const timeoutMs = hookTimeoutMs(ctx);
    for (const hook of hooks) {
      if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
      try {
        const result = await withTimeout(hook.run(ctx), timeoutMs);
        if (result?.inject) injects.push({ hookId: hook.id, kind: result.injectKind ?? "other", text: result.inject, ...(result.injectProtected ? { protected: true } : {}) });
      } catch (err) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
      }
    }
    return injects;
  }

  /** Run preToolUse hooks. Cannot affect PermissionPolicy outcome. */
  async runPreToolUse(ctx: PreToolUseContext, emit: EmitFn): Promise<void> {
    const hooks = this.registry.getByEvent<PreToolUseContext>("preToolUse");
    const timeoutMs = hookTimeoutMs(ctx);
    for (const hook of hooks) {
      if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
      try {
        await withTimeout(hook.run(ctx), timeoutMs);
      } catch (err) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
      }
    }
  }

  /** Run postToolUse hooks. Returns optional result replacement and inject strings. */
  async runPostToolUse(ctx: PostToolUseContext, emit: EmitFn): Promise<PostToolUseResult> {
    const hooks = this.registry.getByEvent<PostToolUseContext>("postToolUse");
    const injects: string[] = [];
    let replaceResult: unknown;
    const timeoutMs = hookTimeoutMs(ctx);
    for (const hook of hooks) {
      if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
      try {
        const result: HookResult | undefined = await withTimeout(hook.run(ctx), timeoutMs);
        if (result?.inject) injects.push(result.inject);
        if (result?.replaceResult !== undefined) replaceResult = result.replaceResult;
      } catch (err) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
      }
    }
    // Plan 55 §6: on tool failure, additionally dispatch postToolUseFailure lifecycle hooks. Additive —
    // there are no such hooks by default, so a successful tool call's behavior is unchanged.
    if (!ctx.ok) {
      // Plan 171 §7 (171 검증 V3): 실패 훅에도 같은 도구 호출 ID · 권한 답(선택) — postToolUse 와 같은 호출을 가리킨다.
      const failureCtx: LifecycleHookContext = {
        runId: ctx.runId, settings: ctx.settings, event: "postToolUseFailure", detail: ctx.toolName,
        ...(ctx.toolCallId ? { toolCallId: ctx.toolCallId } : {}), ...(ctx.permission ? { permission: ctx.permission } : {}),
      };
      for (const hook of this.registry.getByEvent<LifecycleHookContext>("postToolUseFailure")) {
        if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
        try {
          const result: HookResult | undefined = await withTimeout(hook.run(failureCtx), timeoutMs);
          if (result?.inject) injects.push(result.inject);
        } catch (err) {
          emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
        }
      }
    }
    return { replaceResult, injects };
  }

  /** Run stop hooks. Structured continuations carry retry budgets across new runtime runIds. */
  async runStop(ctx: StopContext, emit: EmitFn): Promise<StopHookResult> {
    const hooks = this.registry.getByEvent<StopContext>("stop");
    const injects: string[] = [];
    const continuations: NonNullable<HookResult["continuation"]>[] = [];
    const timeoutMs = hookTimeoutMs(ctx);
    for (const hook of hooks) {
      if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
      try {
        const result = await withTimeout(hook.run(ctx), timeoutMs);
        if (result?.inject) injects.push(result.inject);
        if (result?.continuation) continuations.push(result.continuation);
      } catch (err) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
      }
    }
    return { injects, continuations };
  }

  /**
   * Plan 55 §6: dispatch an extended lifecycle event (sessionStart/sessionEnd/preCompact/...) to its
   * registered hooks. Side-effect oriented; returns each hook's contribution WITH provenance (Plan 121
   * §3.8 / RC-23) instead of an anonymous string, so a caller can attribute auxiliary context back to
   * the hook that produced it. A contribution that exceeds the per-hook byte cap, or that would start
   * after this dispatch's aggregate deadline, is dropped — with a hook-ID-bearing diagnostic emitted —
   * rather than silently truncated or allowed to run unbounded.
   */
  async runLifecycle(ctx: LifecycleHookContext, emit: EmitFn): Promise<HookContribution[]> {
    const hooks = this.registry.getByEvent<LifecycleHookContext>(ctx.event);
    const contributions: HookContribution[] = [];
    const perHookTimeoutMs = hookTimeoutMs(ctx);
    const dispatchDeadline = Date.now() + perHookTimeoutMs * LIFECYCLE_AGGREGATE_TIMEOUT_MULTIPLIER;
    for (const hook of hooks) {
      if (this.registry.isDisabled(hook.id, ctx.settings)) continue;
      const remainingMs = dispatchDeadline - Date.now();
      if (remainingMs <= 0) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] skipped: lifecycle dispatch aggregate deadline exceeded` });
        continue;
      }
      try {
        const result = await withTimeout(hook.run(ctx), Math.min(perHookTimeoutMs, remainingMs));
        if (!result?.inject) continue;
        const byteLength = Buffer.byteLength(result.inject, "utf8");
        if (byteLength > MAX_CONTRIBUTION_BYTES) {
          emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] contribution dropped: ${byteLength} bytes exceeds ${MAX_CONTRIBUTION_BYTES}-byte cap` });
          continue;
        }
        contributions.push({
          hookId: hook.id,
          contributionId: createId("hookc"),
          digest: contributionDigest(result.inject),
          content: result.inject,
          classification: "auxiliary",
        });
      } catch (err) {
        emit({ type: "status", timestamp: new Date().toISOString(), runId: ctx.runId, message: `[hook:${hook.id}] ${err instanceof Error ? err.message : String(err)}` });
      }
    }
    return contributions;
  }
}

function hookTimeoutMs(ctx: { settings: { hooks: { timeoutMs?: number } } }): number {
  const timeoutMs = ctx.settings.hooks.timeoutMs;
  return Number.isFinite(timeoutMs) && timeoutMs! > 0 ? timeoutMs! : DEFAULT_HOOK_TIMEOUT_MS;
}
