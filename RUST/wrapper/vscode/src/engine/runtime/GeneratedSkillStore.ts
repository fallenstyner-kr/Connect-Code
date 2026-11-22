import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { legacyWorkspaceStateDir, workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 54 §7 — skillify review artifacts. Candidate skills are written as review artifacts under
 * `<central data folder>/skills-generated/<name>/SKILL.md` (1.8.0; the old `.connect-code/skills/generated` is read-only compat) and are NEVER auto-activated; promotion flips the
 * status flag, and only `promoted` entries reach the runtime catalog (`loadRuntimeSkillCatalog` →
 * `SkillIndex.addPromotedGenerated`; draft/disabled stay inert, a same-named skill wins). An `index.json` tracks
 * names/status without relying on directory enumeration.
 */
export type GeneratedSkillStatus = "draft" | "promoted" | "disabled";

export interface GeneratedSkillEntry {
  name: string;
  description: string;
  status: GeneratedSkillStatus;
  generated: string;
}

/** Conservative secret detector used to block promotion of unsafe candidates (Plan 54 §7). */
export function looksLikeSecret(text: string): boolean {
  return (
    /sk-[A-Za-z0-9]{8,}/.test(text) ||
    /ghp_[A-Za-z0-9]{20,}/.test(text) ||
    /\b(api[_-]?key|password|secret|token)\b\s*[:=]/i.test(text) ||
    /-----BEGIN [A-Z ]*PRIVATE KEY-----/.test(text)
  );
}

/**
 * QA v60: 이 함수는 `[^a-z0-9]` 를 전부 버렸다. 한국어 우선 제품에서 그 결과는 둘이었다 —
 * 순수 한글 이름(`배포점검`)은 빈 문자열이 되어 **거부**됐고, 섞인 이름(`배포-check`)은 조용히
 * **`check` 로 바뀌어 저장**됐다. 뒤쪽이 더 나쁘다: 사용자가 지은 이름이 아닌 것이 목록에 뜬다.
 *
 * 유니코드 글자·숫자를 남기되 **파일 이름 안전성은 그대로 지킨다** — `\p{L}\p{N}` 은 경로 구분자
 * (`/` `\`), 상위 경로(`.`), 제어문자, 콜론·와일드카드를 전부 배제하므로 traversal 여지가 없다.
 * NFC 정규화는 같은 글자의 다른 표현이 두 항목이 되는 것을 막는다(macOS 의 NFD 파일명).
 */
function sanitizeName(name: string): string {
  return name
    .normalize("NFC")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60);
}

/**
 * 저장될 이름과 사용자가 친 이름이 다른가. 다르면 호출부가 **그 사실을 말하고** 저장한다 —
 * 조용한 개명이 F-4 의 나쁜 절반이었다.
 */
export function generatedSkillStoredName(rawName: string): string {
  return sanitizeName(rawName);
}

export class GeneratedSkillStore {
  constructor(private workspaceRoot: string) {}

  /**
   * 1.8.0 S3a (결정 8 D6): 앱이 만드는 생성 스킬은 중앙 데이터 폴더의 `skills-generated/` 에 쓴다(`prepareWorkspaceData` 전이면
   * 기본 이름 폴더). 작업공간의 `.connect-code/skills/` 는 사용자가 만드는 스킬이라 남지만, 그 아래 `generated/` 는 앱이 쓰던 자리라
   * 이제 **읽기 호환만** 한다 — 중앙 색인이 아직 없을 때(이주 전 · 이주가 건너뛴 경우) 그 색인과 SKILL.md 를 읽는다. 쓰기는 언제나 중앙이다.
   */
  private baseDir(): string {
    return workspaceStatePaths(this.workspaceRoot).skillsGenerated;
  }

  /** 1.7.x 이하의 위치 — 읽기 전용. */
  private legacyBaseDir(): string {
    return path.join(legacyWorkspaceStateDir(this.workspaceRoot), "skills", "generated");
  }

  private indexFile(): string {
    return path.join(this.baseDir(), "index.json");
  }

  private skillFile(name: string): string {
    return path.join(this.baseDir(), name, "SKILL.md");
  }

  /** 읽을 색인 — 중앙에 있으면 중앙, 없으면 레거시(읽기 전용). */
  private readableIndexFile(): string {
    const central = this.indexFile();
    if (existsSync(central)) return central;
    const legacy = path.join(this.legacyBaseDir(), "index.json");
    return existsSync(legacy) ? legacy : central;
  }

  async list(): Promise<GeneratedSkillEntry[]> {
    const file = this.readableIndexFile();
    if (!existsSync(file)) return [];
    try {
      return JSON.parse(await readFile(file, "utf8")) as GeneratedSkillEntry[];
    } catch (error) {
      throw new Error(`Failed to parse generated-skill index at ${file}: ${(error as Error).message}`);
    }
  }

  async get(name: string): Promise<GeneratedSkillEntry | undefined> {
    return (await this.list()).find((s) => s.name === sanitizeName(name));
  }

  async read(name: string): Promise<string | undefined> {
    const safe = sanitizeName(name);
    const file = this.skillFile(safe);
    if (existsSync(file)) return readFile(file, "utf8");
    // 중앙에 본문이 없으면 레거시 사본을 읽는다 — 레거시 색인에서 이어받은 항목(중앙 색인을 처음 쓴 `create` 가 옮겨 적은 것)의 본문이 거기 있다.
    const legacy = path.join(this.legacyBaseDir(), safe, "SKILL.md");
    return existsSync(legacy) ? readFile(legacy, "utf8") : undefined;
  }

  /** Create a draft review artifact. Throws if a candidate with the name already exists. */
  async create(rawName: string, description: string): Promise<GeneratedSkillEntry> {
    const name = sanitizeName(rawName);
    if (!name) throw new Error("Skill name must contain at least one alphanumeric character.");
    return withFileLock(`${this.indexFile()}.lock`, async () => {
      const index = await this.list();
      if (index.some((s) => s.name === name)) throw new Error(`A generated skill named "${name}" already exists.`);
      const entry: GeneratedSkillEntry = { name, description, status: "draft", generated: new Date().toISOString() };
      index.unshift(entry);
      await mkdir(path.dirname(this.skillFile(name)), { recursive: true });
      await writeFile(this.skillFile(name), renderSkillArtifact(entry), "utf8");
      await writeJsonAtomic(this.indexFile(), index);
      return entry;
    });
  }

  async setStatus(name: string, status: GeneratedSkillStatus): Promise<GeneratedSkillEntry | undefined> {
    const safe = sanitizeName(name);
    return withFileLock(`${this.indexFile()}.lock`, async () => {
      const index = await this.list();
      const entry = index.find((s) => s.name === safe);
      if (!entry) return undefined;
      entry.status = status;
      // 레거시 색인에서 읽은 항목이면 중앙에 그 폴더가 아직 없다.
      await mkdir(path.dirname(this.skillFile(safe)), { recursive: true });
      await writeFile(this.skillFile(safe), renderSkillArtifact(entry), "utf8");
      await writeJsonAtomic(this.indexFile(), index);
      return entry;
    });
  }
}

function renderSkillArtifact(entry: GeneratedSkillEntry): string {
  return [
    "---",
    `name: ${entry.name}`,
    `description: ${entry.description}`,
    `status: ${entry.status}`,
    `generated: ${entry.generated}`,
    "---",
    "",
    `# Skill candidate: ${entry.name}`,
    "",
    "> Review artifact — NOT auto-activated. Promote with `/skill promote <name>` after review.",
    "",
    entry.description,
    "",
    "## Promotion checklist (Plan 54 §7)",
    "- [ ] clear trigger",
    "- [ ] bounded steps",
    "- [ ] workspace-safe behavior",
    "- [ ] no secrets",
    "- [ ] no external side effects",
    "",
  ].join("\n");
}
