/**
 * Cowork Business — Proposal Service
 *
 * Manages the lifecycle of AI-generated proposals (document & image):
 * create → preview → apply/reject, with conflict detection and the
 * proposal state machine from 21 §2.
 *
 * Proposals are stored as CoworkProposalRecord JSON sidecars under the
 * artifact's revisions directory. The actual proposal content lives in an
 * ai-proposal revision; applying it produces a new ai-apply revision.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/21 §2; GUI_Plan/08 §7; GUI_Plan/09 §8
 */

import { mkdir, readFile } from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic, withFileLock, createId } from "../../engine/runtime/AtomicFile.js";
import type { CoworkProposalRecord } from "../contracts/assets.js";
import {
  transitionProposalStatus,
  type ProposalStatus,
  type ProposalKind,
  type ApplyResult,
} from "../contracts/project.js";
import { sanitizeCoworkId } from "../storage/pathSafety.js";

export class ProposalError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ProposalError";
  }
}

export interface CreateProposalInput {
  projectId: string;
  artifactId: string;
  taskId: string;
  kind: ProposalKind;
  baseRevisionId: string;
  proposalRevisionId: string;
  summary: string;
  runId?: string;
}

export class CoworkProposalService {
  constructor(private readonly projectRoot: string) {}

  private proposalsDir(artifactId: string): string {
    return path.join(this.projectRoot, "artifacts", sanitizeCoworkId(artifactId, "artifactId"), "proposals");
  }

  private proposalPath(artifactId: string, proposalId: string): string {
    return path.join(this.proposalsDir(artifactId), `${sanitizeCoworkId(proposalId, "proposalId")}.json`);
  }

  private indexPath(artifactId: string): string {
    return path.join(this.proposalsDir(artifactId), "index.json");
  }

  async create(input: CreateProposalInput): Promise<CoworkProposalRecord> {
    const proposalId = createId("prop");
    const now = new Date().toISOString();
    const record: CoworkProposalRecord = {
      proposalId,
      projectId: input.projectId,
      artifactId: input.artifactId,
      taskId: input.taskId,
      kind: input.kind,
      status: "created",
      baseRevisionId: input.baseRevisionId,
      proposalRevisionId: input.proposalRevisionId,
      summary: input.summary,
      createdAt: now,
      updatedAt: now,
      runId: input.runId,
    };
    const dir = this.proposalsDir(input.artifactId);
    await mkdir(dir, { recursive: true });
    const filePath = this.proposalPath(input.artifactId, proposalId);
    await withFileLock(`${filePath}.lock`, async () => {
      await writeJsonAtomic(filePath, record);
    });
    await this.addToIndex(input.artifactId, proposalId, now);
    return record;
  }

  async get(artifactId: string, proposalId: string): Promise<CoworkProposalRecord> {
    const raw = await this.readJson(this.proposalPath(artifactId, proposalId));
    return raw as CoworkProposalRecord;
  }

  async list(artifactId: string): Promise<CoworkProposalRecord[]> {
    let index: { proposalIds?: string[] };
    try {
      index = (await this.readJson(this.indexPath(artifactId))) as typeof index;
    } catch {
      return [];
    }
    const records: CoworkProposalRecord[] = [];
    for (const id of index.proposalIds ?? []) {
      try {
        sanitizeCoworkId(id, "proposalId");
        records.push(await this.get(artifactId, id));
      } catch {
        // Skip damaged entries.
      }
    }
    return records;
  }

  /** Count proposals awaiting user review (created or previewing). */
  async pendingCount(artifactId: string): Promise<number> {
    const all = await this.list(artifactId);
    return all.filter((p) => p.status === "created" || p.status === "previewing").length;
  }

  /**
   * Transition a proposal's status via the state machine.
   * Throws ProposalError on illegal transition.
   */
  async transition(
    artifactId: string,
    proposalId: string,
    event: "preview" | "apply_start" | "apply_success" | "apply_conflict" | "reject" | "discard",
  ): Promise<CoworkProposalRecord> {
    const filePath = this.proposalPath(artifactId, proposalId);
    let result!: CoworkProposalRecord;
    await withFileLock(`${filePath}.lock`, async () => {
      const current = (await this.readJson(filePath)) as CoworkProposalRecord;
      const next: ProposalStatus | null = transitionProposalStatus(current.status, event);
      if (next === null) {
        throw new ProposalError(
          "ILLEGAL_TRANSITION",
          `Cannot apply '${event}' to proposal in status '${current.status}'`,
        );
      }
      result = { ...current, status: next, updatedAt: new Date().toISOString() };
      await writeJsonAtomic(filePath, result);
    });
    return result;
  }

  /**
   * Record an apply outcome on the proposal. On success, transitions to
   * 'applied'; on conflict, transitions to 'conflict'.
   */
  async recordApplyResult(
    artifactId: string,
    proposalId: string,
    applyResult: ApplyResult,
  ): Promise<CoworkProposalRecord> {
    if (applyResult.ok) {
      return this.transition(artifactId, proposalId, "apply_success");
    }
    if (applyResult.conflict) {
      return this.transition(artifactId, proposalId, "apply_conflict");
    }
    // Non-conflict failure → reject.
    return this.transition(artifactId, proposalId, "reject");
  }

  private async addToIndex(artifactId: string, proposalId: string, now: string): Promise<void> {
    const indexPath = this.indexPath(artifactId);
    await withFileLock(`${indexPath}.lock`, async () => {
      let index: { schemaVersion: number; proposalIds: string[]; updatedAt: string };
      try {
        index = (await this.readJson(indexPath)) as typeof index;
      } catch {
        index = { schemaVersion: 1, proposalIds: [], updatedAt: now };
      }
      if (!index.proposalIds.includes(proposalId)) index.proposalIds.push(proposalId);
      index.updatedAt = now;
      await writeJsonAtomic(indexPath, index);
    });
  }

  private async readJson(filePath: string): Promise<unknown> {
    const text = await readFile(filePath, "utf8");
    try {
      return JSON.parse(text);
    } catch {
      throw new ProposalError("BAD_JSON", `Invalid JSON at ${filePath}`);
    }
  }
}
