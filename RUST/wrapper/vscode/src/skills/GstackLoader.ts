import { readFile, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";

export interface GstackSkill {
  name: string;
  title: string;
  path: string;
  body: string;
}

export class GstackLoader {
  constructor(private readonly root = process.cwd()) {}

  async list(): Promise<GstackSkill[]> {
    const base = path.join(this.root, "Skill", "Gstack");
    if (!existsSync(base)) return [];
    const entries = await readdir(base, { withFileTypes: true }).catch(() => []);
    const skills: GstackSkill[] = [];
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const file = path.join(base, entry.name, "SKILL.md");
      if (!existsSync(file)) continue;
      const body = await readFile(file, "utf8");
      skills.push({ name: slashName(entry.name), title: titleFrom(body, entry.name), path: file, body });
    }
    return skills.sort((a, b) => a.name.localeCompare(b.name));
  }

  async get(name: string): Promise<GstackSkill | undefined> {
    const normalized = slashName(name);
    return (await this.list()).find((skill) => skill.name === normalized);
  }
}

function slashName(value: string): string {
  return value.replace(/^gstack[-_]?/i, "").replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-+|-+$/g, "").toLowerCase();
}

function titleFrom(body: string, fallback: string): string {
  const firstHeading = body.split(/\r?\n/).find((line) => line.startsWith("# "));
  return firstHeading ? firstHeading.replace(/^#\s+/, "").trim() : fallback;
}
