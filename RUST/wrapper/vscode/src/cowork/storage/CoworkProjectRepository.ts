/**
 * Cowork Storage — Project Repository
 *
 * Creates/opens/recovers Cowork projects on disk. Atomic writes via the shared
 * AtomicFile primitives. Project has no kind; holds Tasks + Artifacts.
 * Runs in the agent process (node:fs allowed); no vscode/electron/DOM imports.
 * Reference: GUI_Plan/07 §3, §4, §9, §10, §11
 */

import { mkdir, readFile, readdir } from "node:fs/promises";
import * as path from "node:path";
import {
  writeJsonAtomic,
  withFileLock,
  createId,
} from "../../engine/runtime/AtomicFile.js";
import type {
  CoworkProjectManifestV1,
  CoworkProjectPolicyDefaults,
} from "../contracts/project.js";
import { DEFAULT_PROJECT_POLICY } from "../contracts/project.js";
import { validateProjectManifest, ValidationError } from "./validators.js";
import { toPosixRelative } from "./pathSafety.js";
import { COWORK_VERSION } from "../version.js";

export const PROJECT_MANIFEST_FILE = "cowork.project.json";
export const TASK_INDEX_REL = "tasks/index.json";
export const ARTIFACT_INDEX_REL = "artifacts/index.json";
const MAX_PROJECT_DIRECTORY_ATTEMPTS = 1000;

export interface CreateCoworkProjectInput {
  name: string;
  description?: string;
  appVersion: string;
  locale?: string;
  instructions?: string;
  connectedFolders?: CoworkProjectManifestV1["connectedFolders"];
  policyDefaults?: Partial<CoworkProjectPolicyDefaults>;
  customInstructions?: string;
  knowledgeBaseRefs?: string[];
  defaultTone?: CoworkProjectManifestV1["defaultTone"];
  defaultOutputFormat?: CoworkProjectManifestV1["defaultOutputFormat"];
}

export interface RecoveryIssue {
  code: string;
  message: string;
  path?: string;
  recovered: boolean;
}

export interface RecoveryReport {
  projectRoot: string;
  ok: boolean;
  issues: RecoveryIssue[];
  manifest?: CoworkProjectManifestV1;
}

export interface CoworkProjectHandle {
  projectId: string;
  projectRoot: string;
  manifest: CoworkProjectManifestV1;
}

function slugify(name: string): string {
  const base = name
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60);
  return base.length > 0 ? base : "project";
}

export class CoworkProjectRepository {
  constructor(private readonly projectsRoot: string) {}

  /** Create a new project directory + manifest under projectsRoot. */
  async create(input: CreateCoworkProjectInput): Promise<CoworkProjectHandle> {
    await mkdir(this.projectsRoot, { recursive: true });

    const projectId = createId("proj");
    const slug = slugify(input.name);
    let projectRoot = "";
    // Reserve rather than merely probe the directory.  The old exists→mkdir
    // sequence had both an unbounded collision loop and a TOCTOU window where
    // another process could create the same path before our recursive mkdir.
    // `mkdir` is the atomic claim on Windows and POSIX filesystems.
    for (let attempt = 0; attempt < MAX_PROJECT_DIRECTORY_ATTEMPTS; attempt += 1) {
      const suffix = attempt === 0 ? "" : `-${attempt}`;
      const candidate = path.join(this.projectsRoot, `${slug}${suffix}-${projectId.slice(-8)}`);
      try {
        await mkdir(candidate);
        projectRoot = candidate;
        break;
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code !== "EEXIST") throw error;
      }
    }
    if (!projectRoot) {
      throw Object.assign(new Error(`COWORK_PROJECT_PATH_COLLISION_LIMIT (${MAX_PROJECT_DIRECTORY_ATTEMPTS})`), {
        code: "COWORK_PROJECT_PATH_COLLISION_LIMIT",
      });
    }

    const now = new Date().toISOString();
    const manifest: CoworkProjectManifestV1 = {
      schemaVersion: 1,
      projectId,
      name: input.name,
      description: input.description,
      createdAt: now,
      updatedAt: now,
      appVersionCreated: input.appVersion,
      appVersionUpdated: input.appVersion,
      // Not a constructor input: the Cowork version is a property of this code,
      // not of the host that called it, so hosts cannot report a wrong value.
      coworkVersionCreated: COWORK_VERSION,
      coworkVersionUpdated: COWORK_VERSION,
      taskIndexPath: "tasks/index.json",
      artifactIndexPath: "artifacts/index.json",
      assetsDirectory: "assets",
      connectedFolders: input.connectedFolders ?? [],
      referenceIds: [],
      instructions: input.instructions,
      projectMemoryEnabled: false,
      exportProfiles: [],
      locale: input.locale,
      policyDefaults: { ...DEFAULT_PROJECT_POLICY, ...input.policyDefaults },
      customInstructions: input.customInstructions,
      knowledgeBaseRefs: input.knowledgeBaseRefs,
      defaultTone: input.defaultTone,
      defaultOutputFormat: input.defaultOutputFormat,
    };

    await mkdir(path.join(projectRoot, "tasks"), { recursive: true });
    await mkdir(path.join(projectRoot, "artifacts"), { recursive: true });
    await mkdir(path.join(projectRoot, "assets", "original"), { recursive: true });
    await mkdir(path.join(projectRoot, "assets", "derived"), { recursive: true });
    await mkdir(path.join(projectRoot, "assets", "thumbnails"), { recursive: true });
    await mkdir(path.join(projectRoot, "exports"), { recursive: true });

    const manifestPath = path.join(projectRoot, PROJECT_MANIFEST_FILE);
    await withFileLock(`${manifestPath}.lock`, async () => {
      await writeJsonAtomic(manifestPath, manifest);
      await writeJsonAtomic(path.join(projectRoot, TASK_INDEX_REL), {
        schemaVersion: 1,
        taskIds: [],
        updatedAt: now,
      });
      await writeJsonAtomic(path.join(projectRoot, ARTIFACT_INDEX_REL), {
        schemaVersion: 1,
        artifactIds: [],
        updatedAt: now,
      });
    });

    return { projectId, projectRoot, manifest };
  }

  /** Open an existing project by its root directory; validates the manifest. */
  async open(projectRoot: string): Promise<CoworkProjectHandle> {
    const manifestPath = path.join(projectRoot, PROJECT_MANIFEST_FILE);
    const raw = await this.readJson(manifestPath);
    const manifest = validateProjectManifest(raw);
    return { projectId: manifest.projectId, projectRoot, manifest };
  }

  /** Persist manifest changes atomically under the project lock. */
  async saveManifest(
    projectRoot: string,
    mutate: (m: CoworkProjectManifestV1) => CoworkProjectManifestV1,
  ): Promise<CoworkProjectManifestV1> {
    const manifestPath = path.join(projectRoot, PROJECT_MANIFEST_FILE);
    let result!: CoworkProjectManifestV1;
    await withFileLock(`${manifestPath}.lock`, async () => {
      const current = validateProjectManifest(await this.readJson(manifestPath));
      const next = mutate(current);
      next.updatedAt = new Date().toISOString();
      // Stamp the writer version on every mutation so a project opened by a
      // newer Cowork records that it has been touched by it.
      next.coworkVersionUpdated = COWORK_VERSION;
      await writeJsonAtomic(manifestPath, next);
      result = next;
    });
    return result;
  }

  /**
   * Recover a project whose index/manifest may be damaged. Scans task/artifact
   * directories and rebuilds the index caches. Never overwrites canonical
   * manifests; only rebuilds derived index files.
   */
  async recover(projectRoot: string): Promise<RecoveryReport> {
    const issues: RecoveryIssue[] = [];
    const manifestPath = path.join(projectRoot, PROJECT_MANIFEST_FILE);

    let manifest: CoworkProjectManifestV1 | undefined;
    try {
      manifest = validateProjectManifest(await this.readJson(manifestPath));
    } catch (error) {
      issues.push({
        code: "MANIFEST_INVALID",
        message: error instanceof Error ? error.message : "manifest invalid",
        path: toPosixRelative(PROJECT_MANIFEST_FILE),
        recovered: false,
      });
      return { projectRoot, ok: false, issues };
    }

    // Rebuild task index from tasks/<id>/task.json
    const taskIds = await this.scanIds(projectRoot, "tasks", "task.json", issues);
    await writeJsonAtomic(path.join(projectRoot, TASK_INDEX_REL), {
      schemaVersion: 1,
      taskIds,
      updatedAt: new Date().toISOString(),
    });

    // Rebuild artifact index from artifacts/<id>/artifact.json
    const artifactIds = await this.scanIds(projectRoot, "artifacts", "artifact.json", issues);
    await writeJsonAtomic(path.join(projectRoot, ARTIFACT_INDEX_REL), {
      schemaVersion: 1,
      artifactIds,
      updatedAt: new Date().toISOString(),
    });

    return { projectRoot, ok: true, issues, manifest };
  }

  private async scanIds(
    projectRoot: string,
    subdir: string,
    manifestFile: string,
    issues: RecoveryIssue[],
  ): Promise<string[]> {
    const base = path.join(projectRoot, subdir);
    let entries: string[];
    try {
      entries = await readdir(base);
    } catch {
      return [];
    }
    const ids: string[] = [];
    for (const entry of entries) {
      const manifestPath = path.join(base, entry, manifestFile);
      try {
        const raw = await this.readJson(manifestPath);
        const id = (raw as { taskId?: string; artifactId?: string }).taskId
          ?? (raw as { artifactId?: string }).artifactId;
        if (typeof id === "string" && id.length > 0) ids.push(id);
      } catch {
        issues.push({
          code: "ENTRY_SCAN_FAILED",
          message: `Could not read ${subdir}/${entry}/${manifestFile}`,
          path: toPosixRelative(path.join(subdir, entry, manifestFile)),
          recovered: false,
        });
      }
    }
    return ids;
  }

  private async readJson(filePath: string): Promise<unknown> {
    const text = await readFile(filePath, "utf8");
    try {
      return JSON.parse(text);
    } catch {
      throw new ValidationError("BAD_JSON", `Invalid JSON at ${filePath}`, filePath);
    }
  }

}
