import { mkdir, readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 55 §3.2 — durable project memory split into notes and directives. Directives are surfaced
 * clearly in context but are NOT auto-promoted to policy without user approval. Stored CONNECT-native at
 * `.connect-code/omc/project-memory.json`.
 */
export interface ProjectMemoryEntry {
  text: string;
  ts: string;
}

interface ProjectMemoryData {
  notes: ProjectMemoryEntry[];
  directives: ProjectMemoryEntry[];
}

const CAP = 100;

export class ProjectMemoryStore {
  constructor(private workspaceRoot: string) {}

  private file(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더의 `omc/`(`prepareWorkspaceData` 전이면 기본 이름 폴더).
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "project-memory.json");
  }

  async load(): Promise<ProjectMemoryData> {
    const f = this.file();
    if (!existsSync(f)) return { notes: [], directives: [] };
    try {
      const parsed = JSON.parse(await readFile(f, "utf8")) as Partial<ProjectMemoryData>;
      return { notes: parsed.notes ?? [], directives: parsed.directives ?? [] };
    } catch (error) {
      throw new Error(`Failed to parse project memory at ${f}: ${(error as Error).message}`);
    }
  }

  private async add(kind: "notes" | "directives", text: string): Promise<ProjectMemoryEntry> {
    const trimmed = text.trim();
    if (!trimmed) throw new Error("Project-memory entry must not be empty.");
    return withFileLock(`${this.file()}.lock`, async () => {
      const data = await this.load();
      const entry: ProjectMemoryEntry = { text: trimmed, ts: new Date().toISOString() };
      data[kind].push(entry);
      if (data[kind].length > CAP) data[kind].splice(0, data[kind].length - CAP);
      await mkdir(path.dirname(this.file()), { recursive: true });
      await writeJsonAtomic(this.file(), data);
      return entry;
    });
  }

  addNote(text: string): Promise<ProjectMemoryEntry> {
    return this.add("notes", text);
  }

  addDirective(text: string): Promise<ProjectMemoryEntry> {
    return this.add("directives", text);
  }

  async stats(): Promise<{ notes: number; directives: number }> {
    const data = await this.load();
    return { notes: data.notes.length, directives: data.directives.length };
  }

  async render(): Promise<string> {
    const data = await this.load();
    const lines = ["# Project memory", ""];
    lines.push("## Directives (active — not auto-promoted to policy)");
    lines.push(data.directives.length ? data.directives.map((d) => `- ${d.text}`).join("\n") : "- (none)");
    lines.push("");
    lines.push("## Notes");
    lines.push(data.notes.length ? data.notes.map((n) => `- ${n.text}`).join("\n") : "- (none)");
    return lines.join("\n");
  }
}
