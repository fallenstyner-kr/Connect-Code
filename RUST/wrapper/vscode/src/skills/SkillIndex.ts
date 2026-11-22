/** Log contract: in-memory skill indexing emits no logs; source read failures use existing caller policy. */
import { loadSkillsFromPaths, type SkillRecord } from "./SkillLoader.js";
import { GeneratedSkillStore } from "../engine/runtime/GeneratedSkillStore.js";

export interface SkillSearchInput {
  name?: string;
  query?: string;
  limit?: number;
}

export interface SkillSearchResult {
  skills: Array<{ name: string; description: string; body: string }>;
  total: number;
  truncated: boolean;
  message?: string;
}

const BODY_EXCERPT_BYTES = 4 * 1024;

export class SkillIndex {
  private records: SkillRecord[] = [];
  private loadedPaths: string[] = [];

  static async fromPaths(paths: string[]): Promise<SkillIndex> {
    const index = new SkillIndex();
    await index.reload(paths);
    return index;
  }

  async reload(paths: string[]): Promise<void> {
    this.loadedPaths = paths.slice();
    this.records = await loadSkillsFromPaths(paths);
  }

  /** Instruction add-ons share the same index as file-backed skills; explicit files win by name. */
  addRecords(records: readonly SkillRecord[]): void {
    for (const record of records) if (!this.records.some(existing => existing.name === record.name)) this.records.push(record);
  }

  /**
   * Plan 54 §3 — merge PROMOTED generated skills (`.connect-code/skills/generated`) into the active
   * index. Only promoted candidates are loaded (draft/disabled stay inert); existing skills with the
   * same name are not overridden. Returns the number added.
   */
  async addPromotedGenerated(workspaceRoot: string): Promise<number> {
    const store = new GeneratedSkillStore(workspaceRoot);
    const promoted = (await store.list()).filter((s) => s.status === "promoted");
    let added = 0;
    for (const entry of promoted) {
      if (this.records.some((r) => r.name === entry.name)) continue;
      const body = (await store.read(entry.name)) ?? entry.description;
      this.records.push({ name: entry.name, description: entry.description, body, path: `generated:${entry.name}` });
      added += 1;
    }
    if (added > 0) this.records.sort((a, b) => a.name.localeCompare(b.name));
    return added;
  }

  get count(): number {
    return this.records.length;
  }

  get pathCount(): number {
    return this.loadedPaths.length;
  }

  list(): SkillRecord[] {
    return this.records.slice();
  }

  search(input: SkillSearchInput): SkillSearchResult {
    if (this.records.length === 0) {
      return { skills: [], total: 0, truncated: false, message: "No skills loaded. Use the Skills button in the sidebar to add a folder or file." };
    }
    const name = input.name?.trim().toLowerCase();
    const query = input.query?.trim().toLowerCase();
    let pool: SkillRecord[] = this.records;
    let exactByName = false;
    if (name) {
      const exact = pool.find((record) => record.name.toLowerCase() === name);
      if (exact) {
        pool = [exact];
        exactByName = true;
      } else {
        pool = pool.filter((record) => record.name.toLowerCase().startsWith(name));
      }
    }
    if (query) {
      const scored = pool
        .map((record) => ({ record, score: scoreSkill(record, query) }))
        .filter((entry) => entry.score > 0)
        .sort((a, b) => b.score - a.score);
      pool = scored.map((entry) => entry.record);
    }
    const limit = clampLimit(input.limit, name && !query ? 1 : 5);
    const sliced = pool.slice(0, limit);
    const fullBody = exactByName && sliced.length === 1;
    return {
      skills: sliced.map((record) => ({
        name: record.name,
        description: record.description,
        body: fullBody ? record.body : excerpt(record.body),
      })),
      total: pool.length,
      truncated: pool.length > sliced.length,
    };
  }
}

function scoreSkill(record: SkillRecord, query: string): number {
  return countOccurrences(record.name.toLowerCase(), query) * 3
    + countOccurrences(record.description.toLowerCase(), query) * 2
    + countOccurrences(record.body.toLowerCase(), query);
}

function countOccurrences(haystack: string, needle: string): number {
  if (!needle) return 0;
  let count = 0;
  let from = 0;
  while (true) {
    const idx = haystack.indexOf(needle, from);
    if (idx < 0) break;
    count++;
    from = idx + needle.length;
  }
  return count;
}

function excerpt(body: string): string {
  const bytes = Buffer.byteLength(body, "utf8");
  if (bytes <= BODY_EXCERPT_BYTES) return body;
  const buf = Buffer.from(body, "utf8");
  const view = buf as unknown as Uint8Array;
  let end = BODY_EXCERPT_BYTES;
  while (end > 0 && (view[end] & 0xC0) === 0x80) end--;
  return buf.subarray(0, end).toString("utf8") + "\n\n[...truncated, use name= to fetch full]";
}

function clampLimit(value: number | undefined, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.min(20, Math.floor(value)));
}
