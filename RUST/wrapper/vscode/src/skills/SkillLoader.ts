/** Log contract: skill parsing/loading emits no logs; failures retain the caller's existing policy. */
import { readFile, readdir, stat } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";

export interface SkillMcpConfig {
  name: string;
  transport: "stdio" | "http";
  command?: string;
  args?: string[];
  url?: string;
  env?: Record<string, string>;
}

export interface SkillRecord {
  name: string;
  description: string;
  body: string;
  path: string;
  mcp?: SkillMcpConfig;
}

/** 스킬 본문 상한. Claude 애드온 계층(`src/engine/addons`)도 같은 상한으로 절단 여부를 진단한다. */
export const MAX_BODY_BYTES = 16 * 1024;
/** 경로 없는 상수. 아래 절단 로직의 주석이 이유를 적어 두었다. */
export const TRUNCATION_FOOTER = "\n\n[...truncated skill content...]";

export async function loadSkillsFromPaths(paths: string[]): Promise<SkillRecord[]> {
  const seen = new Set<string>();
  const records: SkillRecord[] = [];
  for (const raw of paths) {
    const resolved = path.resolve(raw);
    if (!existsSync(resolved)) continue;
    const info = await stat(resolved).catch(() => null);
    if (!info) continue;
    if (info.isFile()) {
      if (!resolved.toLowerCase().endsWith(".md")) continue;
      await appendRecord(resolved, records, seen);
      continue;
    }
    if (info.isDirectory()) {
      await collectSkillsFromDir(resolved, records, seen, 0);
    }
  }
  return records.sort((a, b) => a.name.localeCompare(b.name));
}

async function collectSkillsFromDir(
  dir: string,
  records: SkillRecord[],
  seen: Set<string>,
  depth: number,
): Promise<void> {
  if (depth > 3) return;
  const direct = path.join(dir, "SKILL.md");
  if (existsSync(direct)) await appendRecord(direct, records, seen);
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name === ".git" || entry.name === "target") continue;
      await collectSkillsFromDir(path.join(dir, entry.name), records, seen, depth + 1);
    } else if (entry.isFile() && entry.name.toLowerCase() === "skill.md") {
      await appendRecord(path.join(dir, entry.name), records, seen);
    }
  }
}

async function appendRecord(file: string, records: SkillRecord[], seen: Set<string>): Promise<void> {
  if (seen.has(file)) return;
  seen.add(file);
  const raw = await readFile(file, "utf8").catch(() => "");
  if (!raw) return;
  const parsed = parseSkill(raw, file);
  if (!parsed) return;
  records.push(parsed);
}

export function parseSkill(raw: string, file: string): SkillRecord | null {
  const lines = raw.split(/\r?\n/);
  let fm: { name?: string; description?: string; mcp?: SkillMcpConfig } = {};
  let bodyStart = 0;
  if (lines[0]?.trim() === "---") {
    let end = -1;
    for (let i = 1; i < lines.length; i++) {
      if (lines[i].trim() === "---") { end = i; break; }
    }
    if (end > 0) {
      fm = parseFrontmatter(lines.slice(1, end));
      bodyStart = end + 1;
    }
  }
  const name = (fm.name ?? path.basename(path.dirname(file))).trim();
  if (!name) return null;
  let body = lines.slice(bodyStart).join("\n");
  body = stripPreamble(body);
  body = body.replace(/<!--\s*AUTO-GENERATED[\s\S]*?-->/g, "");
  body = body.trim();
  if (!body) return null;
  const bytes = Buffer.byteLength(body, "utf8");
  if (bytes > MAX_BODY_BYTES) {
    /*
     * 절단 표시에 **경로를 넣지 않는다** (GUI_Plan 51 §4.2.1).
     *
     * 이 본문은 모델에게도 가고 화면에도 갈 수 있다. 예전에는 `source: <절대 경로>`가
     * 붙어서, 스킬 하나가 16KB를 넘기만 하면 사용자의 홈 디렉터리 경로(계정명 포함)가
     * 함께 나갔다. 어느 파일이었는지는 카탈로그가 ID로 알고 있다.
     *
     * 그리고 footer를 **포함한** 결과가 상한 안에 들어야 한다. 예전에는 잘라 낸 뒤에
     * 붙여서 결과가 상한을 넘었다.
     */
    const buf = Buffer.from(body, "utf8");
    const view = buf as unknown as Uint8Array;
    let end = MAX_BODY_BYTES - Buffer.byteLength(TRUNCATION_FOOTER, "utf8");
    if (end < 0) end = 0;
    while (end > 0 && (view[end] & 0xC0) === 0x80) end--;
    body = buf.subarray(0, end).toString("utf8") + TRUNCATION_FOOTER;
  }
  return { name, description: (fm.description ?? "").trim(), body, path: file, mcp: fm.mcp };
}

function parseFrontmatter(lines: string[]): { name?: string; description?: string; mcp?: SkillMcpConfig } {
  const out: { name?: string; description?: string; mcp?: SkillMcpConfig } = {};
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const m = line.match(/^([A-Za-z_][\w-]*):\s*(.*)$/);
    if (!m) { i++; continue; }
    const key = m[1].trim();
    /*
     * 블록 지시자는 `|`·`>` 에 선택적 chomping(`+`/`-`) · 들여쓰기(1-9) 표시자만 붙고 그 뒤가 공백·주석·끝일 때다 (gap G-14).
     * 예전 정규식은 `>`·`|` 로 **시작하기만** 하면 블록으로 읽어 `description: >=2 retries` 의 값을 통째로 버렸다.
     */
    const header = /^([|>])(?:([+-])?([1-9])?|([1-9])([+-]))(?:\s+#.*)?\s*$/.exec(m[2]);
    const blockStyle = header?.[1];
    const explicitIndent = Number(header?.[3] ?? header?.[4] ?? 0);
    const pipe = !!blockStyle;
    const inline = pipe ? "" : m[2].trim();
    if (key === "mcp" && !inline && !pipe) {
      // Collect indented block for mcp:
      const block: string[] = [];
      i++;
      while (i < lines.length) {
        const next = lines[i];
        if (next.trim() && !/^\s/.test(next)) break;
        block.push(next);
        i++;
      }
      const mcp = parseMcpBlock(block);
      if (mcp) out.mcp = mcp;
      continue;
    }
    if (pipe) {
      const collected: string[] = [];
      i++;
      /*
       * 블록 들여쓰기는 표시자가 있으면 그 값, 없으면 첫 내용 줄의 들여쓰기다. 그만큼만 벗겨 중첩 들여쓰기를 남기고 (gap G-14 —
       * 예전에는 줄마다 자기 들여쓰기를 다 벗겨 목록 · 코드가 평탄해졌다). 블록은 들여 쓰지 않은 줄(다음 키)에서 끝난다.
       * 블록보다 덜 들여 썼지만 여전히 들여 쓴 줄은 YAML 로는 틀린 입력이지만, 예전 파서처럼 이어 읽고 그 줄의 들여쓰기만 벗긴다 —
       * 끊으면 설명 뒷부분이 진단 없이 사라진다 (독립 리뷰 L-4).
       */
      let blockIndent = explicitIndent;
      while (i < lines.length) {
        const next = lines[i];
        if (next.trim() === "") { collected.push(""); i++; continue; }
        const indent = /^\s*/.exec(next)![0].length;
        if (blockIndent === 0) blockIndent = indent;
        if (indent === 0) break;
        collected.push(next.slice(Math.min(indent, blockIndent)));
        i++;
      }
      // 접힘(`>`)은 블록 들여쓰기의 줄끼리만 잇는다 — 더 들여 쓴 줄은 YAML 처럼 줄바꿈을 지킨다.
      const value = blockStyle === ">"
        ? collected.reduce((text, current, index) => {
          const previous = collected[index - 1];
          const fold = previous !== undefined && previous !== "" && current !== "" && !/^\s/.test(previous) && !/^\s/.test(current);
          return index === 0 ? current : `${text}${fold ? " " : "\n"}${current}`;
        }, "").trim()
        : collected.join("\n").trim();
      assignFrontmatter(out, key, value);
      continue;
    }
    assignFrontmatter(out, key, inline);
    i++;
  }
  return out;
}

function parseMcpBlock(lines: string[]): SkillMcpConfig | undefined {
  const fields: Record<string, string | string[]> = {};
  let i = 0;
  while (i < lines.length) {
    const line = lines[i].trimStart();
    const m = line.match(/^([A-Za-z_][\w-]*):\s*(.*)$/);
    if (m) {
      const key = m[1];
      const val = m[2].trim();
      if (key === "args") {
        // Handle inline JSON array: args: ["-y", "@playwright/mcp@latest"]
        if (val.startsWith("[")) {
          try {
            const parsed = JSON.parse(val) as unknown;
            if (Array.isArray(parsed)) {
              fields[key] = (parsed as unknown[]).map(String);
              i++;
              continue;
            }
          } catch { /* fall through to list parsing */ }
        }
        // Handle multi-line YAML list:
        // args:
        //   - "-y"
        const items: string[] = [];
        i++;
        while (i < lines.length) {
          const next = lines[i].trimStart();
          if (next.startsWith("- ")) {
            items.push(next.slice(2).trim().replace(/^["']|["']$/g, ""));
            i++;
          } else {
            break;
          }
        }
        if (items.length > 0) fields[key] = items;
        continue;
      }
      fields[key] = val.replace(/^["']|["']$/g, "");
    }
    i++;
  }
  const name = typeof fields.name === "string" ? fields.name : undefined;
  const transport = fields.transport === "http" ? "http" : "stdio";
  if (!name) return undefined;
  const config: SkillMcpConfig = { name, transport };
  if (typeof fields.command === "string") config.command = fields.command;
  if (Array.isArray(fields.args)) config.args = fields.args;
  if (typeof fields.url === "string") config.url = fields.url;
  return config;
}

function assignFrontmatter(out: { name?: string; description?: string; mcp?: SkillMcpConfig }, key: string, value: string): void {
  if (key === "name") out.name = value;
  else if (key === "description") out.description = value;
}

function stripPreamble(body: string): string {
  const lines = body.split(/\r?\n/);
  const start = lines.findIndex((line) => /^##\s+Preamble\s*\(run first\)\s*$/i.test(line));
  if (start < 0) return body;
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i++) {
    if (/^##\s+/.test(lines[i])) { end = i; break; }
  }
  return [...lines.slice(0, start), ...lines.slice(end)].join("\n");
}
