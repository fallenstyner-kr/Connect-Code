import type { ConnectSettings } from "../../config/schema.js";
import type { HookEventType, ConnectHook, HookContext, LifecycleHookContext, HookResult } from "./types.js";

export class HookRegistry {
  private readonly hooks: ConnectHook[] = [];

  register(hook: ConnectHook): void {
    this.hooks.push(hook);
  }

  getByEvent<T extends HookContext>(event: HookEventType): ConnectHook<T>[] {
    return this.hooks.filter((h) => h.event === event) as ConnectHook<T>[];
  }

  isDisabled(hookId: string, settings: ConnectSettings): boolean {
    const disabled = settings.hooks.disabled ?? [];
    return disabled.includes(hookId) || disabled.includes("*");
  }

  /**
   * Plan 55 §6: dispatch a lifecycle event to all registered (non-disabled) hooks for that event,
   * returning their results. Safe to call for any of the extended events; events with no registered
   * hooks simply return an empty array.
   */
  async runLifecycle(event: HookEventType, context: LifecycleHookContext): Promise<HookResult[]> {
    const results: HookResult[] = [];
    for (const hook of this.getByEvent<LifecycleHookContext>(event)) {
      if (this.isDisabled(hook.id, context.settings)) continue;
      const result = await hook.run(context);
      if (result) results.push(result);
    }
    return results;
  }

  count(): number {
    return this.hooks.length;
  }
}
