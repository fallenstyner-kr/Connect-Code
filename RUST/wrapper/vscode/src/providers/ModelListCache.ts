export interface ModelListCacheEntry {
  models: string[];
  expiresAt: number;
}

export class ModelListCache {
  private readonly entries = new Map<string, ModelListCacheEntry>();

  constructor(private readonly ttlMs = 60000) {}

  async getOrLoad(key: string, loader: () => Promise<string[]>): Promise<string[]> {
    const now = Date.now();
    const existing = this.entries.get(key);
    if (existing && existing.expiresAt > now) return [...existing.models];
    const models = await loader();
    this.entries.set(key, { models: [...models], expiresAt: now + this.ttlMs });
    return models;
  }

  clear(key?: string): void {
    if (key) this.entries.delete(key);
    else this.entries.clear();
  }

  size(): number {
    return this.entries.size;
  }
}

export const defaultModelListCache = new ModelListCache();
