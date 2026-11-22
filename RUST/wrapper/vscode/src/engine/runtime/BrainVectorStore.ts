import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock } from "./AtomicFile.js";
import { cosineSimilarity } from "./BrainEmbedder.js";

/**
 * Second Brain vector index (Plan 13 extension). Persists one unit-length embedding per note as
 * JSONL at `<brainPath>/vectors.jsonl`. Search is cosine similarity, scoped to a single embedding
 * `model` so a remote query vector is never compared against a local one (incompatible spaces).
 *
 * The vault is bounded (~500 notes), so upsert rewrites the whole file under a lock — simple and
 * correct (dedup by id) without the bookkeeping an append-only log would need.
 */
export interface BrainVectorRecord {
  id: string;
  title: string;
  /** Embedding-space label (see BrainEmbedder.model); search only compares same-model records. */
  model: string;
  vector: number[];
  updatedAt: string;
}

export interface BrainVectorHit {
  id: string;
  title: string;
  score: number;
}

export class BrainVectorStore {
  constructor(private readonly basePath: string) {}

  private file(): string {
    return path.join(this.basePath, "vectors.jsonl");
  }

  async all(): Promise<BrainVectorRecord[]> {
    const file = this.file();
    if (!existsSync(file)) return [];
    const raw = await readFile(file, "utf8").catch(() => "");
    const records: BrainVectorRecord[] = [];
    for (const line of raw.split("\n")) {
      if (line.trim().length === 0) continue;
      try {
        const rec = JSON.parse(line) as BrainVectorRecord;
        if (rec && typeof rec.id === "string" && Array.isArray(rec.vector)) records.push(rec);
      } catch {
        // Skip a corrupt line rather than failing the whole index.
      }
    }
    return records;
  }

  /** Insert or replace the vector for a note id. */
  async upsert(record: BrainVectorRecord): Promise<void> {
    const file = this.file();
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(this.basePath, { recursive: true });
      const records = await this.all();
      const next = records.filter((r) => r.id !== record.id);
      next.push(record);
      await writeFile(file, next.map((r) => JSON.stringify(r)).join("\n") + "\n", "utf8");
    });
  }

  /** Replace the entire index in one write (used by reindex). */
  async replaceAll(records: BrainVectorRecord[]): Promise<void> {
    const file = this.file();
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(this.basePath, { recursive: true });
      await writeFile(file, records.map((r) => JSON.stringify(r)).join("\n") + (records.length ? "\n" : ""), "utf8");
    });
  }

  async remove(id: string): Promise<void> {
    const file = this.file();
    if (!existsSync(file)) return;
    await withFileLock(`${file}.lock`, async () => {
      const next = (await this.all()).filter((r) => r.id !== id);
      await writeFile(file, next.map((r) => JSON.stringify(r)).join("\n") + (next.length ? "\n" : ""), "utf8");
    });
  }

  /** Cosine search, scoped to records of the same embedding model as the query. */
  async search(queryVector: number[], model: string, limit = 5): Promise<BrainVectorHit[]> {
    const hits: BrainVectorHit[] = [];
    for (const rec of await this.all()) {
      if (rec.model !== model || rec.vector.length !== queryVector.length) continue;
      const score = cosineSimilarity(queryVector, rec.vector);
      if (score > 0) hits.push({ id: rec.id, title: rec.title, score });
    }
    hits.sort((a, b) => b.score - a.score);
    return hits.slice(0, limit);
  }

  async count(): Promise<number> {
    return (await this.all()).length;
  }
}
