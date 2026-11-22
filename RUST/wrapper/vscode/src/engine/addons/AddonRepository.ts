/**
 * 애드온 설치 저장소 (Plan 177 §6 · §8, P1) — 사용자 전용 영역 `<data>/addons`(`userAddonsDir()`)에 세대별 불변 스냅숏을 둔다.
 * 작업공간에는 아무것도 쓰지 않고 `~/.claude` 를 읽거나 쓰지 않는다.
 *
 * ```text
 * <data>/addons/index.json                 설치 목록 · 현재/이전 세대 포인터 · 켜짐 여부 (원자 교체)
 * <data>/addons/index.lock                 설치 · 롤백 · 삭제 · 켜기/끄기의 프로세스 간 잠금
 * <data>/addons/store/<id>/<gNNNNNN>/      한 세대 — addon.json(검증된 분석 결과) + files/(읽은 바이트 그대로)
 * <data>/addons/staging/<uuid>/            준비 중인 세대(잠금 안에서만 존재 — 잠금을 잡을 때 남은 것을 지운다)
 * ```
 *
 * 규칙:
 * - 설치 ID 는 namespace(출처에서 정한 이름, `[a-z0-9-]`)이고 출처 키(경로 digest)와 묶인다. 같은 ID 에 다른 출처를 설치하면
 *   `ADDON_NAMESPACE_TAKEN` — 덮지 않는다. 버전은 지어내지 않는다(세대 번호와 내용 digest 로 구분).
 * - staging 에 쓰고 **다시 읽어 digest 를 확인한 뒤** 세대 폴더로 rename(같은 볼륨) → index 를 원자 교체한다. 실패 · 중단이면 index 가
 *   그대로라 기존 설치가 보존된다. 같은 내용을 다시 설치하면 새 세대를 만들지 않는다(`unchanged`).
 * - 세대 폴더는 만든 뒤 바뀌지 않는다. 현재 · 이전 둘만 남기고 나머지는 지운다. 롤백은 현재와 이전을 맞바꾼다.
 * - 외부 manifest 가 이 기록의 어떤 필드도 정하지 못한다 — 기록은 이 모듈이 계산한 값으로만 만든다.
 *
 * 로그 계약: 기록하지 않는다. 실패는 `AddonError` 코드로 호출자(`/addons`)에게 간다 — 경로 · 본문을 싣지 않는다. 실행 기록은 슬래시 명령의
 * 기존 감사 통로(이름 · 소요 · 결과 종류)뿐이다.
 */
import { randomUUID } from "node:crypto";
import { mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { renameWithRetry, withFileLock, writeJsonAtomic } from "../runtime/AtomicFile.js";
import { userAddonsDir } from "../runtime/WorkspaceDataPaths.js";
import { computeDigest } from "./AddonSourceResolver.js";
import { ADDON_PARSER_VERSION, CLAUDE_SPEC_BASIS, type AddonAnalysis } from "./ClaudeAddonParser.js";
import { AddonError, type AddonComponent, type AddonDiagnostic, type AddonSupportLevel } from "./AddonTypes.js";

/**
 * 설치 ID(= namespace) 형식. 경로 조각으로 쓰므로 이 형식 밖은 받지 않는다. Windows 장치 이름(`con` · `nul` · `com1` …)은
 * 폴더 이름이 되면 일반 도구로 지울 수 없으므로 거절한다(형식이 소문자 · 숫자 · `-` 만이라 점 뒤 확장자 경우는 없다).
 */
export const ADDON_ID_PATTERN = /^(?!(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$)[a-z0-9][a-z0-9-]{0,39}$/;
const GENERATION_PATTERN = /^g\d{6}$/;
const DIGEST_PATTERN = /^[0-9a-f]{64}$/;

export interface AddonGenerationRef {
  generation: string;
  digest: string;
  installedAt: string;
}

export interface AddonInstallRecord {
  id: string;
  namespace: string;
  sourceKind: "local-folder";
  /** 정규화한 출처 경로(+ 플러그인 경로)의 sha256 — 경로 원문은 남기지 않는다. */
  sourceKey: string;
  /** 화면 표시용 폴더 이름(마지막 조각)과 marketplace 안 플러그인 경로. */
  sourceLabel: string;
  /** `.git` 을 읽어 얻은 커밋(실행 없음). 모르면 없다. */
  sourceCommit?: string;
  pluginName?: string;
  declaredVersion?: string;
  packageName?: string;
  enabled: boolean;
  current: AddonGenerationRef;
  previous?: AddonGenerationRef;
  nextGeneration: number;
  /** 설치 상태와 실행 검증 상태는 다르다(Plan 177 §4). 이 계층은 실행 검증을 하지 않는다. */
  installState: "installed";
  verification: "unverified";
}

interface AddonIndex {
  schema: 1;
  addons: Record<string, AddonInstallRecord>;
}

/** 세대 폴더의 `addon.json` — 설치 시점에 검증한 분석 결과. 런타임 스냅숏은 이것만 읽는다. */
export interface StoredAddon {
  schema: 1;
  id: string;
  namespace: string;
  generation: string;
  digest: string;
  parserVersion: string;
  specBasis: string;
  analyzedAt: string;
  pluginName?: string;
  declaredVersion?: string;
  packageName?: string;
  packageVersion?: string;
  nodeRange?: string;
  layout: string;
  supportLevel: AddonSupportLevel;
  components: AddonComponent[];
  diagnostics: AddonDiagnostic[];
  fileCount: number;
  totalBytes: number;
}

export interface AddonInstallInput {
  analysis: AddonAnalysis;
  namespace: string;
  sourceKey: string;
  sourceLabel: string;
  sourceCommit?: string;
}

export interface AddonRepositoryOptions {
  /** 저장소 루트. 없으면 `userAddonsDir()`(데이터 루트 규칙을 따른다). */
  root?: string;
  /** 시험 전용 — staging 을 검증한 뒤 세대 폴더로 옮기기 직전에 부른다(던지면 설치 실패를 흉내 낸다). */
  afterStage?: (stageDir: string) => Promise<void> | void;
}

/**
 * 목록에서 ID 하나 — **자기 속성만**, 형식이 맞는 ID 만. `index.addons["constructor"]` 처럼 프로토타입의 값을 기록으로 읽으면
 * `/addons enable constructor` 가 목록을 깨진 기록으로 덮어쓴다.
 */
function recordOf(index: AddonIndex, id: string): AddonInstallRecord | undefined {
  return ADDON_ID_PATTERN.test(id) && Object.prototype.hasOwnProperty.call(index.addons, id) ? index.addons[id] : undefined;
}

function generationName(sequence: number): string {
  return `g${String(sequence).padStart(6, "0")}`;
}

function isGenerationRef(value: unknown): value is AddonGenerationRef {
  const ref = value as Partial<AddonGenerationRef> | undefined;
  return !!ref && typeof ref.generation === "string" && GENERATION_PATTERN.test(ref.generation)
    && typeof ref.digest === "string" && DIGEST_PATTERN.test(ref.digest) && typeof ref.installedAt === "string";
}

function isInstallRecord(id: string, value: unknown): value is AddonInstallRecord {
  const record = value as Partial<AddonInstallRecord> | undefined;
  return !!record && record.id === id && ADDON_ID_PATTERN.test(id) && record.namespace === id
    && typeof record.sourceKey === "string" && typeof record.enabled === "boolean" && isGenerationRef(record.current)
    && (record.previous === undefined || isGenerationRef(record.previous)) && Number.isInteger(record.nextGeneration);
}

export class AddonRepository {
  readonly root: string;
  private readonly afterStage?: AddonRepositoryOptions["afterStage"];

  constructor(options: AddonRepositoryOptions = {}) {
    this.root = options.root ?? userAddonsDir();
    this.afterStage = options.afterStage;
  }

  private get indexPath(): string {
    return path.join(this.root, "index.json");
  }

  private generationDir(id: string, generation: string): string {
    if (!ADDON_ID_PATTERN.test(id) || !GENERATION_PATTERN.test(generation)) throw new AddonError("ADDON_INDEX_CORRUPT");
    return path.join(this.root, "store", id, generation);
  }

  /** 설치 목록. 파일이 없으면 빈 목록, 형식이 틀리면 `ADDON_INDEX_CORRUPT`(덮어쓰지 않는다 — 기록을 잃지 않게). */
  async readIndex(): Promise<AddonIndex> {
    let raw: string;
    try {
      raw = await readFile(this.indexPath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return { schema: 1, addons: {} };
      throw new AddonError("ADDON_INDEX_CORRUPT");
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw.charCodeAt(0) === 0xfeff ? raw.slice(1) : raw);
    } catch {
      throw new AddonError("ADDON_INDEX_CORRUPT");
    }
    const index = parsed as Partial<AddonIndex> | null;
    if (!index || index.schema !== 1 || !index.addons || typeof index.addons !== "object") throw new AddonError("ADDON_INDEX_CORRUPT");
    for (const [id, record] of Object.entries(index.addons)) if (!isInstallRecord(id, record)) throw new AddonError("ADDON_INDEX_CORRUPT");
    return index as AddonIndex;
  }

  async list(): Promise<AddonInstallRecord[]> {
    return Object.values((await this.readIndex()).addons).sort((a, b) => a.id.localeCompare(b.id));
  }

  async get(id: string): Promise<AddonInstallRecord | undefined> {
    return recordOf(await this.readIndex(), id);
  }

  /** 세대 하나의 검증된 분석 결과. ID · 세대 · digest 가 포인터와 다르면 `ADDON_INDEX_CORRUPT`. */
  async readGeneration(id: string, ref: AddonGenerationRef): Promise<StoredAddon> {
    const file = path.join(this.generationDir(id, ref.generation), "addon.json");
    let stored: StoredAddon;
    try {
      stored = JSON.parse(await readFile(file, "utf8")) as StoredAddon;
    } catch {
      throw new AddonError("ADDON_INDEX_CORRUPT");
    }
    if (!stored || stored.schema !== 1 || stored.id !== id || stored.generation !== ref.generation || stored.digest !== ref.digest || !Array.isArray(stored.components)) {
      throw new AddonError("ADDON_INDEX_CORRUPT");
    }
    // 항목 모양까지 본다 — 손상 · 손 편집된 `addon.json`(`components: [null]` 등)이 실행 조립에서 던지지 않고 이 애드온만 빠지게.
    if (!stored.components.every((component) => !!component && typeof component === "object" && typeof component.kind === "string" && typeof component.status === "string")) {
      throw new AddonError("ADDON_INDEX_CORRUPT");
    }
    return stored;
  }

  /** 잠금 안에서 일한다. 잠금을 잡으면 지난 중단이 남긴 staging 을 먼저 치운다. */
  private async locked<T>(work: () => Promise<T>): Promise<T> {
    try {
      await mkdir(this.root, { recursive: true });
    } catch {
      throw new AddonError("ADDON_STORE_WRITE_FAILED");
    }
    let entered = false;
    try {
      return await withFileLock(path.join(this.root, "index.lock"), async () => {
        entered = true;
        await rm(path.join(this.root, "staging"), { recursive: true, force: true }).catch(() => undefined);
        return work();
      });
    } catch (error) {
      if (!entered) throw new AddonError("ADDON_LOCK_TIMEOUT");
      throw error;
    }
  }

  private async writeIndex(index: AddonIndex): Promise<void> {
    try {
      await writeJsonAtomic(this.indexPath, index);
    } catch {
      throw new AddonError("ADDON_STORE_WRITE_FAILED");
    }
  }

  /**
   * 새 세대로 설치(또는 갱신)한다. 같은 내용이면 `unchanged`. 다른 출처가 같은 ID 를 쓰고 있으면 `ADDON_NAMESPACE_TAKEN`.
   * 어느 단계에서 실패해도 index 는 이전 그대로다.
   */
  async install(input: AddonInstallInput): Promise<{ record: AddonInstallRecord; outcome: "installed" | "updated" | "unchanged" }> {
    const id = input.namespace;
    if (!ADDON_ID_PATTERN.test(id)) throw new AddonError("ADDON_BAD_NAMESPACE");
    const { analysis } = input;
    return this.locked(async () => {
      const index = await this.readIndex();
      const existing = recordOf(index, id);
      if (existing && existing.sourceKey !== input.sourceKey) throw new AddonError("ADDON_NAMESPACE_TAKEN");
      if (existing && existing.current.digest === analysis.snapshot.digest) return { record: existing, outcome: "unchanged" as const };

      const sequence = existing?.nextGeneration ?? 1;
      const generation = generationName(sequence);
      const stageDir = path.join(this.root, "staging", randomUUID());
      const target = this.generationDir(id, generation);
      const parsed = analysis.parsed;
      const stored: StoredAddon = {
        schema: 1,
        id,
        namespace: id,
        generation,
        digest: analysis.snapshot.digest,
        parserVersion: ADDON_PARSER_VERSION,
        specBasis: CLAUDE_SPEC_BASIS,
        analyzedAt: new Date().toISOString(),
        ...(parsed.pluginName ? { pluginName: parsed.pluginName } : {}),
        ...(parsed.declaredVersion ? { declaredVersion: parsed.declaredVersion } : {}),
        ...(parsed.packageName ? { packageName: parsed.packageName } : {}),
        ...(parsed.packageVersion ? { packageVersion: parsed.packageVersion } : {}),
        ...(parsed.nodeRange ? { nodeRange: parsed.nodeRange } : {}),
        layout: parsed.layout,
        supportLevel: parsed.supportLevel,
        components: parsed.components,
        diagnostics: parsed.diagnostics,
        fileCount: analysis.snapshot.files.size,
        totalBytes: analysis.snapshot.totalBytes,
      };
      try {
        try {
          for (const [rel, content] of analysis.snapshot.files) {
            const file = path.join(stageDir, "files", ...rel.split("/"));
            await mkdir(path.dirname(file), { recursive: true });
            await writeFile(file, content as unknown as Uint8Array);
          }
          await writeFile(path.join(stageDir, "addon.json"), JSON.stringify(stored, null, 2), "utf8");
          // 다시 읽어 분석한 바이트와 같은지 확인한다 — 쓰기가 잘렸거나 바뀌었으면 세대를 만들지 않는다.
          const readBack = new Map<string, Buffer>();
          for (const rel of analysis.snapshot.files.keys()) readBack.set(rel, await readFile(path.join(stageDir, "files", ...rel.split("/"))));
          if (computeDigest(readBack) !== analysis.snapshot.digest) throw new AddonError("ADDON_STORE_WRITE_FAILED");
        } catch (error) {
          if (error instanceof AddonError) throw error;
          throw new AddonError("ADDON_STORE_WRITE_FAILED");
        }
        await this.afterStage?.(stageDir);
        try {
          await mkdir(path.dirname(target), { recursive: true });
          // 지난 중단이 index 갱신 전에 남긴 같은 이름의 세대 폴더 — 어떤 포인터도 가리키지 않는다.
          await rm(target, { recursive: true, force: true });
          await renameWithRetry(stageDir, target);
        } catch {
          throw new AddonError("ADDON_STORE_WRITE_FAILED");
        }
        const record: AddonInstallRecord = {
          id,
          namespace: id,
          sourceKind: "local-folder",
          sourceKey: input.sourceKey,
          sourceLabel: input.sourceLabel.slice(0, 120),
          ...(input.sourceCommit ? { sourceCommit: input.sourceCommit } : {}),
          ...(parsed.pluginName ? { pluginName: parsed.pluginName } : {}),
          ...(parsed.declaredVersion ? { declaredVersion: parsed.declaredVersion } : {}),
          ...(parsed.packageName ? { packageName: parsed.packageName } : {}),
          enabled: existing?.enabled ?? true,
          current: { generation, digest: analysis.snapshot.digest, installedAt: stored.analyzedAt },
          ...(existing ? { previous: existing.current } : {}),
          nextGeneration: sequence + 1,
          installState: "installed",
          verification: "unverified",
        };
        try {
          await this.writeIndex({ ...index, addons: { ...index.addons, [id]: record } });
        } catch (error) {
          await rm(target, { recursive: true, force: true }).catch(() => undefined);
          throw error;
        }
        await this.pruneGenerations(record);
        return { record, outcome: existing ? "updated" as const : "installed" as const };
      } finally {
        await rm(stageDir, { recursive: true, force: true }).catch(() => undefined);
      }
    });
  }

  /** 현재 · 이전 세대만 남긴다. 실패는 삼킨다(남은 폴더는 어떤 포인터도 가리키지 않는다). */
  private async pruneGenerations(record: AddonInstallRecord): Promise<void> {
    const keep = new Set([record.current.generation, record.previous?.generation].filter(Boolean));
    const dir = path.join(this.root, "store", record.id);
    for (const name of await readdir(dir).catch(() => [] as string[])) {
      if (!keep.has(name)) await rm(path.join(dir, name), { recursive: true, force: true }).catch(() => undefined);
    }
  }

  private async mutate(id: string, change: (record: AddonInstallRecord) => Promise<AddonInstallRecord> | AddonInstallRecord): Promise<AddonInstallRecord> {
    return this.locked(async () => {
      const index = await this.readIndex();
      const record = recordOf(index, id);
      if (!record) throw new AddonError("ADDON_NOT_INSTALLED");
      const next = await change(record);
      await this.writeIndex({ ...index, addons: { ...index.addons, [id]: next } });
      return next;
    });
  }

  async setEnabled(id: string, enabled: boolean): Promise<AddonInstallRecord> {
    return this.mutate(id, (record) => ({ ...record, enabled }));
  }

  /** 이전 세대로 되돌린다(현재와 이전을 맞바꾼다 — 한 번 더 하면 원래대로). 이전 세대를 읽을 수 없으면 바꾸지 않는다. */
  async rollback(id: string): Promise<AddonInstallRecord> {
    return this.mutate(id, async (record) => {
      if (!record.previous) throw new AddonError("ADDON_NO_PREVIOUS");
      await this.readGeneration(id, record.previous);
      return { ...record, current: record.previous, previous: record.current };
    });
  }

  /** 그 애드온만 지운다 — index 에서 먼저 빼고(원자) 세대 폴더를 지운다. 다른 애드온 · 사용자 설정은 건드리지 않는다. */
  async remove(id: string): Promise<{ removed: AddonInstallRecord; filesRemoved: boolean }> {
    return this.locked(async () => {
      const index = await this.readIndex();
      const record = recordOf(index, id);
      if (!record) throw new AddonError("ADDON_NOT_INSTALLED");
      const addons = { ...index.addons };
      delete addons[id];
      await this.writeIndex({ ...index, addons });
      const filesRemoved = await rm(path.join(this.root, "store", id), { recursive: true, force: true }).then(() => true, () => false);
      return { removed: record, filesRemoved };
    });
  }
}

/** 설치 ID 후보를 만든다 — 소문자 · `[a-z0-9-]` · 40자. 만들 수 없으면 `undefined`. */
export function namespaceCandidate(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const candidate = value.toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40).replace(/-+$/, "");
  return ADDON_ID_PATTERN.test(candidate) ? candidate : undefined;
}

/** 표시용 digest 앞부분. */
export function shortDigest(digest: string): string {
  return digest.slice(0, 12);
}
