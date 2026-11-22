import type { RuntimeUsage } from "../engine/runtime/MessageTypes.js";

export interface PromptCacheStatsSnapshot {
  requests: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  cacheTokenRatio: number;
}

export class PromptCacheStats {
  private snapshotValue: PromptCacheStatsSnapshot = {
    requests: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    cacheTokenRatio: 0,
  };

  record(usage: RuntimeUsage): PromptCacheStatsSnapshot {
    this.snapshotValue.requests += 1;
    this.snapshotValue.inputTokens += usage.inputTokens ?? 0;
    this.snapshotValue.outputTokens += usage.outputTokens ?? 0;
    this.snapshotValue.cacheReadTokens += usage.cacheReadTokens ?? 0;
    this.snapshotValue.cacheWriteTokens += usage.cacheWriteTokens ?? 0;
    const cache = this.snapshotValue.cacheReadTokens + this.snapshotValue.cacheWriteTokens;
    const input = this.snapshotValue.inputTokens + cache;
    this.snapshotValue.cacheTokenRatio = input > 0 ? cache / input : 0;
    return this.snapshot();
  }

  snapshot(): PromptCacheStatsSnapshot {
    return { ...this.snapshotValue };
  }
}
