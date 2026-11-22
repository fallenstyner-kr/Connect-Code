/**
 * Run only index write transactions off the agent/extension event loop.
 * The caller supplies parameterized internal SQL and an already validated store identity.
 * Each job closes its SQLite connection before acknowledging; idle workers hold no files.
 *
 * 로그 계약: 계측 없음. 본문·SQL·경로·원문 오류는 기록하지 않는다. 실패는 분류 코드로
 * 호출자에게 전달돼 원천이 pending으로 남는다. idle worker는 프로세스 종료를 붙잡지 않는다.
 */
import { Worker } from "node:worker_threads";
import { classifySqliteError } from "./SqliteDriver.js";
import type { CheckpointResult } from "./ContextStore.js";
import { ContextStoreError } from "./types.js";

type Parameter = string | number | null;
interface Reply {
  id: number;
  ok: boolean;
  changes?: number;
  checkpoint?: CheckpointResult;
  errcode?: number;
  code?: string;
}
interface Pending {
  resolve(value: { changes: number; checkpoint?: CheckpointResult }): void;
  reject(reason: Error): void;
  timer: ReturnType<typeof setTimeout>;
}

// Literal source keeps the same worker in CJS VSIX and Electron's single-file agent bundle.
// No renderer input, credentials, or user-authored JavaScript enters this source.
const SOURCE = String.raw`
const { parentPort, workerData } = require('node:worker_threads');
const fs = require('node:fs');
const sqlite = require('node:sqlite');
const Database = sqlite.DatabaseSync || sqlite.Database;
let writes = 0;
parentPort.on('message', job => {
  let db, reply;
  try {
    const stat = fs.statSync(workerData.file);
    if (String(stat.dev) !== workerData.dev || String(stat.ino) !== workerData.ino) throw new Error('STORE_IDENTITY_CHANGED');
    db = new Database(workerData.file, { allowExtension: false });
    db.exec('PRAGMA busy_timeout=10; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL; PRAGMA journal_size_limit=8388608');
    db.exec('BEGIN IMMEDIATE');
    try {
      const id = db.prepare("SELECT value FROM store_meta WHERE key='store_id'").get();
      const generation = db.prepare("SELECT value FROM store_meta WHERE key='generation'").get();
      if (!id || id.value !== workerData.storeId || !generation || Number(generation.value) !== workerData.generation) throw new Error('STORE_IDENTITY_CHANGED');
      const statement = db.prepare(job.sql);
      let changes = 0;
      for (const row of job.rows) changes += Number(statement.run(...row).changes);
      db.exec('COMMIT');
      const previous = Math.floor(writes / 200);
      writes += changes > 0 ? job.writes : 0;
      let checkpoint;
      if (Math.floor(writes / 200) !== previous) {
        try {
          const row = db.prepare('PRAGMA wal_checkpoint(PASSIVE)').get();
          checkpoint = { busy: Number(row.busy), log: Number(row.log), checkpointed: Number(row.checkpointed) };
        } catch { /* checkpoint is maintenance; committed data remains successful */ }
      }
      reply = { id: job.id, ok: true, changes, ...(checkpoint ? { checkpoint } : {}) };
    } catch (error) {
      try { db.exec('ROLLBACK'); } catch {}
      throw error;
    }
  } catch (error) {
    reply = { id: job.id, ok: false, ...(typeof error.errcode === 'number' ? { errcode: error.errcode } : {}), ...(typeof error.code === 'string' && /^E[A-Z]+$/.test(error.code) ? { code: error.code } : {}) };
  } finally {
    try { db && db.close(); } catch {}
  }
  parentPort.postMessage(reply);
});
`;

export class IndexBatchWriter {
  private worker: Worker | undefined;
  private nextId = 0;
  private readonly pending = new Map<number, Pending>();
  private closed = false;

  constructor(private readonly identity: { file: string; dev: string; ino: string; storeId: string; generation: number }) {}

  run(sql: string, rows: readonly (readonly Parameter[])[], writes: number): Promise<{ changes: number; checkpoint?: CheckpointResult }> {
    if (this.closed) return Promise.reject(new ContextStoreError("CONTEXT_STORE_UNAVAILABLE"));
    if (this.pending.size >= 16) return Promise.reject(new ContextStoreError("STORE_BUSY", "store-busy"));
    let worker: Worker;
    try {
      worker = this.worker ?? this.start();
    } catch {
      return Promise.reject(new ContextStoreError("UNKNOWN", "unknown"));
    }
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.fail(worker), 10_000);
      this.pending.set(id, { resolve, reject, timer });
      worker.ref();
      try { worker.postMessage({ id, sql, rows, writes }); }
      catch { this.fail(worker); }
    });
  }

  private start(): Worker {
    const worker = new Worker(SOURCE, { eval: true, workerData: this.identity });
    this.worker = worker;
    worker.on("message", (value: unknown) => {
      const reply = value as Reply;
      const pending = this.pending.get(reply.id);
      if (!pending) return;
      this.pending.delete(reply.id);
      clearTimeout(pending.timer);
      if (this.pending.size === 0) worker.unref();
      if (reply.ok) pending.resolve({ changes: reply.changes ?? 0, ...(reply.checkpoint ? { checkpoint: reply.checkpoint } : {}) });
      else pending.reject(classifySqliteError(reply));
    });
    worker.on("error", () => this.fail(worker));
    worker.on("exit", () => this.fail(worker));
    worker.unref();
    return worker;
  }

  private fail(worker: Worker): void {
    if (this.worker !== worker) return;
    this.worker = undefined;
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(new ContextStoreError("UNKNOWN", "unknown"));
    }
    this.pending.clear();
    void worker.terminate().catch(() => undefined);
  }

  close(): void {
    this.closed = true;
    if (this.worker) this.fail(this.worker);
  }
}
