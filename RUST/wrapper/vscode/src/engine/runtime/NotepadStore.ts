import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 55 §3.1 — compaction-resistant notepad with three tiers (priority > working > manual). The
 * JSON file is the source of truth; `notepad.md` is rendered as a human-readable artifact and as the
 * text injected on compaction (priority → working → manual order). OMC's `.omc/notepad.md` is read-only
 * compat surfaced on read.
 */
export type NotepadTier = "priority" | "working" | "manual";
export const NOTEPAD_TIERS: NotepadTier[] = ["priority", "working", "manual"];

export interface NotepadEntry {
  text: string;
  ts: string;
}

interface NotepadData {
  priority: NotepadEntry[];
  working: NotepadEntry[];
  manual: NotepadEntry[];
}

const DEFAULT_CAP = 50;

export class NotepadStore {
  constructor(private workspaceRoot: string) {}

  // 1.8.0 S3a: 앱이 만드는 두 파일은 중앙 데이터 폴더의 `omc/` 에 둔다(`prepareWorkspaceData` 전이면 기본 이름 폴더).
  // 작업공간의 `.omc/notepad.md` 는 OMC 가 쓰는 파일이라 그대로 **읽기 전용 호환**이다(`render`) — 쓰지 않는다.
  private jsonFile(): string {
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "notepad.json");
  }

  private mdFile(): string {
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "notepad.md");
  }

  private async load(): Promise<NotepadData> {
    const file = this.jsonFile();
    if (!existsSync(file)) return { priority: [], working: [], manual: [] };
    try {
      const parsed = JSON.parse(await readFile(file, "utf8")) as Partial<NotepadData>;
      return { priority: parsed.priority ?? [], working: parsed.working ?? [], manual: parsed.manual ?? [] };
    } catch (error) {
      throw new Error(`Failed to parse notepad at ${file}: ${(error as Error).message}`);
    }
  }

  private async persist(data: NotepadData): Promise<void> {
    await mkdir(path.dirname(this.jsonFile()), { recursive: true });
    await writeJsonAtomic(this.jsonFile(), data);
    await writeFile(this.mdFile(), renderNotepad(data), "utf8");
  }

  async write(tier: NotepadTier, text: string): Promise<NotepadEntry> {
    const trimmed = text.trim();
    if (!trimmed) throw new Error("Notepad entry must not be empty.");
    return withFileLock(`${this.jsonFile()}.lock`, async () => {
      const data = await this.load();
      const entry: NotepadEntry = { text: trimmed, ts: new Date().toISOString() };
      data[tier].push(entry);
      if (data[tier].length > DEFAULT_CAP) data[tier].splice(0, data[tier].length - DEFAULT_CAP);
      await this.persist(data);
      return entry;
    });
  }

  /** Trim a tier (or all tiers) to the most recent `keep` entries. */
  async prune(tier: NotepadTier | "all", keep: number): Promise<number> {
    const k = Math.max(0, Math.floor(keep));
    return withFileLock(`${this.jsonFile()}.lock`, async () => {
      const data = await this.load();
      const tiers = tier === "all" ? NOTEPAD_TIERS : [tier];
      let removed = 0;
      for (const t of tiers) {
        if (data[t].length > k) {
          removed += data[t].length - k;
          data[t] = data[t].slice(data[t].length - k);
        }
      }
      await this.persist(data);
      return removed;
    });
  }

  async stats(): Promise<Record<NotepadTier, number>> {
    const data = await this.load();
    return { priority: data.priority.length, working: data.working.length, manual: data.manual.length };
  }

  /** Render the CONNECT notepad as markdown, appending OMC compat content when `.omc/notepad.md` exists. */
  async render(): Promise<string> {
    const md = renderNotepad(await this.load());
    const compat = path.join(this.workspaceRoot, ".omc", "notepad.md");
    if (existsSync(compat)) {
      return `${md}\n\n## OMC compat (.omc/notepad.md, read-only)\n\n${await readFile(compat, "utf8")}`;
    }
    return md;
  }
}

function renderNotepad(data: NotepadData): string {
  const section = (title: string, entries: NotepadEntry[]) =>
    `## ${title}\n${entries.length ? entries.map((e) => `- ${e.text}`).join("\n") : "- (empty)"}`;
  // priority -> working -> manual order is the compaction injection order.
  return ["# Notepad", "", section("Priority", data.priority), "", section("Working", data.working), "", section("Manual", data.manual), ""].join("\n");
}
