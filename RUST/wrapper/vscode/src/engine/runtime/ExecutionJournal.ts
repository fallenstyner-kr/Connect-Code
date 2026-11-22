import { existsSync } from "node:fs";
import { mkdir, readFile } from "node:fs/promises";
import * as path from "node:path";
import { createId, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { DATA_DIR_NAME, workspaceStatePaths } from "./WorkspaceDataPaths.js";

export type ExecutionJournalScope = "plan" | "goal";

export interface ExecutionJournalRecord {
  id: string;
  scope: ExecutionJournalScope;
  targetId: string;
  sessionId: string;
  phaseId?: string;
  iteration?: number;
  status: "running";
  mutationCount: number;
  files: string[];
  startedAt: string;
  updatedAt: string;
}

export interface MutationCheckpointEvent {
  toolName: string;
  input: unknown;
}

/** GoalStore · PlanStore 가 시작 때 고아 정리에 여는 저널의 위치를 정하는 선택 옵션 (1.8.0 S3a, F5). */
export interface StoreJournalOptions {
  /** 이 store 가 속한 작업공간 — 주면 `workspaceStatePaths(workspaceRoot).journal`. */
  workspaceRoot?: string;
  /** 저널 파일 경로를 직접 — `workspaceRoot` 보다 우선. */
  journalPath?: string;
}

/**
 * store 파일 옆 저널의 위치 (F5). 예전에는 `basename(stateDir) === ".connect-code" ? dirname : stateDir` 로 작업공간 루트를
 * 거꾸로 계산해 `ExecutionJournal(root)` 를 열었다 — store 가 중앙 데이터 폴더로 옮겨 가면 그 "루트" 는 데이터 폴더 자체이고,
 * 저널은 `workspaces/<데이터 폴더의 slug>-<그 해시>/` 라는 엉뚱한 폴더에 생겼다. 규칙:
 * 1. `journalPath` → 그것. 2. `workspaceRoot` → `workspaceStatePaths(workspaceRoot).journal`.
 * 3. store 가 레거시 배치 `<ws>/.connect-code/<x>.json` 이면 → `workspaceStatePaths(<ws>).journal` — 저널을 쓰는 쪽(`ExecutionJournal(ws)`)과 같은 곳.
 * 4. 그 밖(중앙 데이터 폴더 등) → store 파일과 **같은 폴더**의 `execution-journal.json` — `workspaceStatePaths(ws)` 에서는 이것이 곧 `.journal` 이다.
 */
export function storeJournalPath(storeFilePath: string, options: StoreJournalOptions = {}): string {
  if (options.journalPath) return options.journalPath;
  if (options.workspaceRoot) return workspaceStatePaths(options.workspaceRoot).journal;
  const stateDir = path.dirname(path.resolve(storeFilePath));
  if (path.basename(stateDir) === DATA_DIR_NAME) return workspaceStatePaths(path.dirname(stateDir)).journal;
  return path.join(stateDir, JOURNAL_FILE_NAME);
}

const JOURNAL_FILE_NAME = "execution-journal.json";

/** Durable marker for work that may have mutated the workspace before a process stopped. */
export class ExecutionJournal {
  private filePath: string;

  /**
   * @param workspaceRoot 이 저널이 속한 작업공간. 파일은 `workspaceStatePaths(workspaceRoot).journal`(중앙 데이터 폴더, 1.8.0 S3a).
   *   `prepareWorkspaceData` 가 아직 불리지 않았으면 기본 이름 `<slug>-<key>` 폴더다(시험 · 독립 사용).
   * @param options.filePath 저널 파일을 직접 — store 옆 저널(`storeJournalPath`)을 열 때.
   */
  constructor(workspaceRoot: string, options: { filePath?: string } = {}) {
    this.filePath = options.filePath ?? workspaceStatePaths(workspaceRoot).journal;
  }

  /** 저널 파일 경로를 직접 받아 연다(F5 — 작업공간 루트를 거꾸로 계산하지 않는다). */
  static atPath(filePath: string): ExecutionJournal {
    return new ExecutionJournal(path.dirname(filePath), { filePath });
  }

  /** 실제로 읽고 쓰는 파일(권한 오류로 물러났으면 휘발성 경로). */
  get path(): string {
    return this.filePath;
  }

  async begin(input: Omit<ExecutionJournalRecord, "id" | "status" | "mutationCount" | "files" | "startedAt" | "updatedAt">): Promise<string> {
    const now = new Date().toISOString();
    const record: ExecutionJournalRecord = {
      ...input,
      id: createId("exec"),
      status: "running",
      mutationCount: 0,
      files: [],
      startedAt: now,
      updatedAt: now,
    };
    await this.update((records) => [record, ...records.filter((item) => item.targetId !== input.targetId || item.scope !== input.scope)]);
    return record.id;
  }

  async recordMutation(id: string, event: MutationCheckpointEvent): Promise<void> {
    await this.update((records) => records.map((record) => {
      if (record.id !== id) return record;
      const files = extractFiles(event.input);
      return {
        ...record,
        mutationCount: record.mutationCount + 1,
        files: [...new Set([...record.files, ...files])].slice(0, 100),
        updatedAt: new Date().toISOString(),
      };
    }));
  }

  async complete(id: string): Promise<void> {
    await this.update((records) => records.filter((record) => record.id !== id));
  }

  async open(scope: ExecutionJournalScope, targetId: string): Promise<ExecutionJournalRecord | undefined> {
    return (await this.read()).find((record) => record.scope === scope && record.targetId === targetId);
  }

  private async read(): Promise<ExecutionJournalRecord[]> {
    if (!existsSync(this.filePath)) return [];
    try {
      const parsed = JSON.parse(await readFile(this.filePath, "utf8")) as unknown;
      return Array.isArray(parsed) ? parsed.filter(isRecord) : [];
    } catch {
      return [];
    }
  }

  private async update(mutator: (records: ExecutionJournalRecord[]) => ExecutionJournalRecord[]): Promise<void> {
    const lockPath = `${this.filePath}.lock`;
    await withFileLock(lockPath, async () => {
      const records = mutator(await this.read()).slice(0, 100);
      try {
        await mkdir(path.dirname(this.filePath), { recursive: true });
        await writeJsonAtomic(this.filePath, records);
      } catch (error) {
        // 휘발성 폴더로 물러난다(작업공간 · cwd 로는 가지 않는다). 이미 그 안이거나 물러날 수 없으면 원래 오류.
        const fallback = volatileFallbackOrThrow(this.filePath, error, JOURNAL_FILE_NAME);
        this.filePath = fallback;
        await mkdir(path.dirname(fallback), { recursive: true });
        await writeJsonAtomic(fallback, records);
      }
    });
  }
}

/**
 * 끊긴 실행의 표식에 남은 변경 기록을 사건 한 줄로 (2026-11-03, 독립 검토 M-1).
 *
 * 시작 때 고아 정리는 대상을 멈춤으로 내린 뒤 표식을 지운다 — 남기면 시작마다 같은 대상을 다시 내렸다. 표식의 변경 수 · 파일은
 * 단계 도중 죽은 실행이 무엇을 바꿨는지 남는 유일한 기록이므로, 지우기 전에 대상의 사건으로 옮긴다. 변경이 없으면 `undefined`.
 */
export function journalEvidenceLine(record: ExecutionJournalRecord | undefined): string | undefined {
  if (!record || !(record.mutationCount > 0)) return undefined;
  const files = record.files.length ? ` (${record.files.slice(0, 5).join(", ")}${record.files.length > 5 ? ", …" : ""})` : "";
  const where = record.phaseId ? ` in phase ${record.phaseId}` : "";
  return `The interrupted run had already applied ${record.mutationCount} change(s)${where}${files} — review them before re-running.`;
}

function isRecord(value: unknown): value is ExecutionJournalRecord {
  if (!value || typeof value !== "object") return false;
  const item = value as Partial<ExecutionJournalRecord>;
  return typeof item.id === "string" && typeof item.scope === "string" && typeof item.targetId === "string" && item.status === "running";
}

function extractFiles(input: unknown): string[] {
  if (!input || typeof input !== "object") return [];
  const value = input as Record<string, unknown>;
  const result: string[] = [];
  for (const key of ["path", "file", "filePath", "filename"]) {
    if (typeof value[key] === "string" && value[key]) result.push(value[key] as string);
  }
  return result;
}
