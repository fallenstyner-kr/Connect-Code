import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

export interface BrainEntry {
  id: string;
  createdAt: string;
  updatedAt: string;
  source: "user" | "session" | "goal" | "plan" | "tool";
  title: string;
  content: string;
  tags: string[];
}

export class SecondBrain {
  constructor(private readonly filePath = path.join(os.homedir(), ".connect-code", "brain.json")) {}

  async list(): Promise<BrainEntry[]> {
    if (!existsSync(this.filePath)) return [];
    return JSON.parse(await readFile(this.filePath, "utf8")) as BrainEntry[];
  }

  async search(query: string): Promise<BrainEntry[]> {
    const lower = query.toLowerCase();
    return (await this.list()).filter((entry) => `${entry.title}\n${entry.content}\n${entry.tags.join(" ")}`.toLowerCase().includes(lower));
  }

  async reinforce(text: string, tags: string[] = ["reinforcement"]): Promise<BrainEntry> {
    const now = new Date().toISOString();
    const safe = redactSecrets(text);
    const entry: BrainEntry = {
      id: `brain-${Date.now()}`,
      createdAt: now,
      updatedAt: now,
      source: "user",
      title: safe.slice(0, 80) || "Reinforcement note",
      content: safe,
      tags,
    };
    const entries = [entry, ...(await this.list())];
    await mkdir(path.dirname(this.filePath), { recursive: true });
    await writeFile(this.filePath, JSON.stringify(entries.slice(0, 500), null, 2), "utf8");
    return entry;
  }

  async topology(): Promise<string> {
    const entries = await this.list();
    const tagCounts = new Map<string, number>();
    for (const entry of entries) {
      for (const tag of entry.tags) tagCounts.set(tag, (tagCounts.get(tag) ?? 0) + 1);
    }
    return [...tagCounts.entries()].map(([tag, count]) => `${tag}: ${count}`).join("\n") || "No brain entries.";
  }
}

export function redactSecrets(value: string): string {
  return value
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{10,}/gi, "Bearer [REDACTED]")
    .replace(/\b(api[_-]?key|token|secret|password|bearer|authorization)\b\s*[:=]\s*["']?[^"'\n]+/gi, "$1=[REDACTED]")
    .replace(/\bsk-(?:ant-)?[A-Za-z0-9_-]{10,}/g, "sk-[REDACTED]")
    .replace(/\bey[JK][A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b/g, "[JWT-REDACTED]")
    .replace(/-----BEGIN [^-]+ PRIVATE KEY-----[\s\S]+?-----END [^-]+ PRIVATE KEY-----/g, "[PEM-REDACTED]")
    .replace(/\bAKIA[0-9A-Z]{16}\b/g, "[AWS-KEY-REDACTED]")
    .replace(/\bghp_[A-Za-z0-9]{20,}\b/g, "[GH-PAT-REDACTED]");
}
