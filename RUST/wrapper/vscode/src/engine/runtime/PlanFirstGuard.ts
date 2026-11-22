import { existsSync, realpathSync } from "node:fs";
import { mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import * as path from "node:path";
import type { PlanFirstSettings } from "../../config/schema.js";
import type { ToolSpec } from "../tools/specs.js";
import { classifyBashCommand, requiresPlanFirstForBashLane } from "../tools/impls/Bash/BashValidation.js";
import { parseUnifiedPatch } from "../tools/UnifiedPatch.js";

export interface PlanFirstStatus {
  enabled: boolean;
  requireApproval: boolean;
  planPath: string;
  templatePath: string;
  exists: boolean;
  templateExists: boolean;
  valid: boolean;
  approved: boolean;
  missingSections: string[];
  message: string;
}

export interface PlanFirstDecision {
  allowed: boolean;
  reason: string;
  status: PlanFirstStatus;
}

const REQUIRED_SECTIONS = [
  { label: "# 계획: [작업 제목]", pattern: /^#\s*계획:\s*.+/m },
  { label: "## Context", pattern: /^##\s+Context\b/m },
  { label: "## 변경 파일 목록", pattern: /^##\s+변경 파일 목록(?:\s|$)/m },
  { label: "## 단계별 실행 계획", pattern: /^##\s+단계별 실행 계획(?:\s|$)/m },
  { label: "## 검증 방법", pattern: /^##\s+검증 방법(?:\s|$)/m },
];

const APPROVED_RE = /^Approved:\s*true\s*$/im;
const PLAN_HASH_RE = /^Plan-Hash:\s*([a-f0-9]{64})\s*$/im;
// Splits the plan into body + approval block. The approval block starts at "## 승인 상태".
// Hash only the body so re-running approve with the same content yields a stable hash.
const APPROVAL_BLOCK_RE = /\n##\s+승인 상태[\s\S]*$/;

function planBodyHash(raw: string): string {
  const body = raw.replace(APPROVAL_BLOCK_RE, "").replace(/\s+$/, "");
  return createHash("sha256").update(body, "utf8").digest("hex");
}

export class PlanFirstGuard {
  constructor(
    private readonly settings: PlanFirstSettings,
    private readonly workspaceRoot: string,
    /**
     * When true, a structurally-valid plan satisfies the gate without the manual
     * `/plan-first approve` step. The runtime sets this for all modes so plan execution proceeds
     * without a human approval click; the plan must still exist and be structurally complete.
     */
    private readonly autoApproveValidPlan: boolean = false,
  ) {}

  async assertToolAllowed(spec: ToolSpec, input: unknown): Promise<PlanFirstDecision> {
    if (!this.settings.enabled) return { allowed: true, reason: "Plan First is disabled.", status: await this.disabledStatus() };
    const status = await this.status();
    if (!this.requiresPlan(spec, input)) return { allowed: true, reason: "Tool does not require Plan First approval.", status };
    if (!status.exists) return { allowed: false, reason: `Plan First requires ${this.settings.planPath} before mutating actions.`, status };
    if (!status.valid) return { allowed: false, reason: `Plan First plan is missing required section(s): ${status.missingSections.join(", ")}`, status };
    if (this.settings.requireApproval && !status.approved) {
      if (this.autoApproveValidPlan) {
        return { allowed: true, reason: "Plan First: structurally valid plan auto-approved (no manual approval required).", status };
      }
      return { allowed: false, reason: "Plan First requires user approval. Run /plan-first approve after reviewing the plan.", status };
    }
    return { allowed: true, reason: "Plan First plan is valid and approved.", status };
  }

  async status(): Promise<PlanFirstStatus> {
    const planPath = this.safeWorkspacePath(this.settings.planPath);
    const templatePath = this.safeWorkspacePath(this.settings.templatePath);
    const base = {
      enabled: this.settings.enabled,
      requireApproval: this.settings.requireApproval,
      planPath,
      templatePath,
      templateExists: existsSync(templatePath),
    };
    const raw = await readFile(planPath, "utf8").catch(() => undefined);
    if (!this.settings.enabled) {
      const missingSections = raw === undefined ? [] : REQUIRED_SECTIONS.filter((section) => !section.pattern.test(raw)).map((section) => section.label);
      return {
        ...base,
        exists: raw !== undefined,
        valid: missingSections.length === 0,
        approved: raw === undefined ? false : approvalMatchesBody(raw),
        missingSections,
        message: "Plan First is disabled. The fields above are informational only.",
      };
    }
    if (raw === undefined) {
      return { ...base, exists: false, valid: false, approved: false, missingSections: REQUIRED_SECTIONS.map((section) => section.label), message: `Missing plan file: ${planPath}` };
    }
    const missingSections = REQUIRED_SECTIONS.filter((section) => !section.pattern.test(raw)).map((section) => section.label);
    const valid = missingSections.length === 0;
    const hasApprovedFlag = APPROVED_RE.test(raw);
    const recordedHash = raw.match(PLAN_HASH_RE)?.[1];
    const currentHash = planBodyHash(raw);
    const approved = hasApprovedFlag && recordedHash === currentHash;
    let message: string;
    if (!valid) {
      message = `Plan is missing required section(s): ${missingSections.join(", ")}`;
    } else if (!this.settings.requireApproval) {
      message = "Plan exists and satisfies Plan First requirements.";
    } else if (!hasApprovedFlag) {
      message = "Plan exists and is structurally valid, but approval is missing.";
    } else if (!recordedHash) {
      message = "Approved marker exists but Plan-Hash is missing — re-run /plan-first approve to bind approval to current plan content.";
    } else if (recordedHash !== currentHash) {
      message = "Plan body changed since approval — re-run /plan-first approve to re-bind approval to the new content.";
    } else {
      message = "Plan exists and satisfies Plan First requirements.";
    }
    return { ...base, exists: true, valid, approved, missingSections, message };
  }

  async approve(): Promise<PlanFirstStatus> {
    const status = await this.status();
    if (!status.exists) throw new Error(`Plan file does not exist: ${status.planPath}`);
    if (!status.valid) throw new Error(`Plan cannot be approved until required section(s) exist: ${status.missingSections.join(", ")}`);
    const raw = await readFile(status.planPath, "utf8");
    const body = raw.replace(APPROVAL_BLOCK_RE, "").replace(/\s+$/, "");
    const hash = planBodyHash(body);
    const approvalBlock = `## 승인 상태\n\nApproved: true\nPlan-Hash: ${hash}\nApproved-At: ${new Date().toISOString()}\n`;
    const next = `${body}\n\n${approvalBlock}`;
    await mkdir(path.dirname(status.planPath), { recursive: true });
    await writeFile(status.planPath, next, "utf8");
    return this.status();
  }

  async clear(): Promise<PlanFirstStatus> {
    const planPath = this.safeWorkspacePath(this.settings.planPath);
    await unlink(planPath).catch(() => undefined);
    return this.status();
  }

  private requiresPlan(spec: ToolSpec, input: unknown): boolean {
    if (this.isPlanFileWrite(spec, input)) return false;
    if (spec.permission === "write") return true;
    if (spec.permission === "write-light" && this.settings.guardWriteLight) return true;
    if (spec.name === "multi_agent" && spec.permission === "write-light") {
      const args = (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
      if (args.start === true) return true;
    }
    if (spec.name === "delegate_task" && spec.permission === "write-light") {
      return true;
    }
    if (spec.name === "agent" && spec.permission === "write-light") {
      const args = (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
      if (args.action === "start") return true;
    }
    if (spec.name === "bash" && spec.permission === "execute") {
      const command = commandFromInput(input);
      const lane = classifyBashCommand(command, { workspaceRoot: this.workspaceRoot }).lane;
      return requiresPlanFirstForBashLane(lane);
    }
    return false;
  }

  private isPlanFileWrite(spec: ToolSpec, input: unknown): boolean {
    try {
      return this.isPlanFileWriteUnsafe(spec, input);
    } catch {
      // A path that cannot be resolved inside the workspace is, by definition, not the
      // in-workspace plan file. Return false so the normal write guard / permission / file-op
      // flow handles it (a recoverable soft failure with a clear workspace-boundary message)
      // instead of throwing "Plan First path must stay inside the workspace" up the tool call
      // and derailing the run.
      return false;
    }
  }

  private isPlanFileWriteUnsafe(spec: ToolSpec, input: unknown): boolean {
    if (spec.name === "write_file" || spec.name === "edit_file") {
      const target = stringField(input, "path");
      if (!target) return false;
      return this.safeWorkspacePath(target) === this.safeWorkspacePath(this.settings.planPath);
    }
    if (spec.name === "patch_file") {
      const patch = stringField(input, "patch");
      if (!patch) return false;
      let files;
      try {
        files = parseUnifiedPatch(patch);
      } catch {
        // Malformed patch: treat as non-plan write. isPlanFileWrite=false → requiresPlan
        // continues evaluating spec.permission (write), which then triggers the guard. The
        // patch will fail at execution time anyway, so we err on the side of safety here.
        return false;
      }
      if (files.length === 0) return false;
      const planResolved = this.safeWorkspacePath(this.settings.planPath);
      return files.every((file) => {
        const oldPath = stripPatchPrefix(file.oldPath ?? "");
        const newPath = stripPatchPrefix(file.newPath ?? "");
        // Both sides must point at the plan path (creating a new file uses /dev/null on one side).
        const oldOk = oldPath === "/dev/null" || (oldPath !== "" && this.safeWorkspacePath(oldPath) === planResolved);
        const newOk = newPath === "/dev/null" || (newPath !== "" && this.safeWorkspacePath(newPath) === planResolved);
        return oldOk && newOk;
      });
    }
    return false;
  }

  private safeWorkspacePath(value: string): string {
    const root = path.resolve(this.workspaceRoot);
    const resolved = path.resolve(root, value);
    if (isOutsidePath(root, resolved)) {
      throw new Error(`Plan First path must stay inside the workspace: ${value}`);
    }
    const rootReal = realpathSync(root);
    const materialized = realpathWithMissingTail(resolved);
    if (isOutsidePath(rootReal, materialized)) {
      throw new Error(`Plan First path must stay inside the workspace: ${value}`);
    }
    return resolved;
  }

  private async disabledStatus(): Promise<PlanFirstStatus> {
    try {
      return await this.status();
    } catch (error) {
      return {
        enabled: false,
        requireApproval: this.settings.requireApproval,
        planPath: path.resolve(this.workspaceRoot, this.settings.planPath),
        templatePath: path.resolve(this.workspaceRoot, this.settings.templatePath),
        exists: false,
        templateExists: false,
        valid: false,
        approved: false,
        missingSections: [],
        message: `Plan First is disabled. ${error instanceof Error ? error.message : String(error)}`,
      };
    }
  }
}

function isOutsidePath(root: string, target: string): boolean {
  const relative = path.relative(root, target);
  return relative === ".." || relative.startsWith(`..${path.sep}`) || path.resolve(relative) === relative;
}

function realpathWithMissingTail(target: string): string {
  let current = target;
  const tail: string[] = [];
  while (!existsSync(current)) {
    const parent = path.dirname(current);
    if (parent === current) break;
    tail.unshift(path.basename(current));
    current = parent;
  }
  return path.resolve(realpathSync(current), ...tail);
}

function commandFromInput(input: unknown): string {
  return stringField(input, "command") ?? "";
}

function stringField(input: unknown, key: string): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[key];
  return typeof value === "string" ? value : undefined;
}

function stripPatchPrefix(value: string): string {
  if (value === "/dev/null") return value;
  if (value.startsWith("a/") || value.startsWith("b/")) return value.slice(2);
  return value;
}

function approvalMatchesBody(raw: string): boolean {
  if (!APPROVED_RE.test(raw)) return false;
  const recordedHash = raw.match(PLAN_HASH_RE)?.[1];
  if (!recordedHash) return false;
  return recordedHash === planBodyHash(raw);
}
