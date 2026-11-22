import type { ParallelAgentTask } from "./ParallelAgentCoordinator.js";
import type { SubAgentReport } from "./MultiEditStore.js";

export interface TeammateTaskResult {
  task: ParallelAgentTask;
  message: string;
  error?: string;
  /** Structured report read from the worktree after the worker ran (supervised orchestration). */
  report?: SubAgentReport;
  /**
   * 작업자가 실제로 내놓은 답 (32회차 R32-1).
   *
   * 측정된 결함(2026-09-01): 조언자에게 `src 폴더 요약` 을 위임하자 작업자는 답을 냈는데
   * 돌아온 것은 `{status:"completed", worktreePath, message}` 뿐이었다. 사용자도 모델도
   * 그 답을 볼 수 없었고, 화면은 "끝냈습니다. 결과를 확인했습니다" 로 끝났다.
   *
   * `report` 로는 대신할 수 없다. 그것은 작업자가 `.connect-code/report.json` 을 **써 줬을
   * 때만** 생기는 구조화된 보고서이고, 조언 역할에는 그런 지시가 가지 않는다. 없는 것을
   * 지어내는 대신 실제로 손에 있는 것 — 작업자의 최종 출력 — 을 그대로 담는다.
   *
   * 실행 라이프사이클이 채운다. 채우지 않는 라이프사이클(worktree 준비만 하는 경우)에는
   * `undefined` 이고, 그때는 종전과 똑같이 아무 말도 하지 않는다.
   */
  output?: string;
}

export type TeammateWorkFn = (task: ParallelAgentTask, signal?: AbortSignal) => Promise<void>;

/**
 * 실행 단계만 **답을 돌려줄 수 있다** (32회차 R32-1).
 *
 * `prepare`/`finalize` 는 그대로 `void` 다 — 산출물을 내는 것은 실행뿐이다. 반환형을
 * 넓히기만 했으므로 `Promise<void>` 를 돌려주던 기존 구현은 그대로 들어맞는다.
 */
export type TeammateExecuteFn = (task: ParallelAgentTask, signal?: AbortSignal) => Promise<string | void>;

export type TeammateSuccessOutcome = "completed" | "worktree_ready";
export type TeammateOutcome = TeammateSuccessOutcome | "failed" | "cancelled";

export interface TeammateLifecycle {
  prepare?: TeammateWorkFn;
  execute?: TeammateExecuteFn;
  finalize?: (task: ParallelAgentTask, outcome: TeammateOutcome) => Promise<void>;
  // When execute returns without error, this is the outcome used. Lifecycles that only
  // prepare a worktree (no real AI work) should set this to "worktree_ready" to avoid
  // falsely reporting completion.
  successOutcome?: TeammateSuccessOutcome;
}

const NOOP_EXECUTE: TeammateExecuteFn = async () => {
  await Promise.resolve();
};

export class InProcessTeammateTask {
  constructor(private readonly task: ParallelAgentTask, private readonly lifecycle: TeammateLifecycle = {}) {}

  async run(signal?: AbortSignal): Promise<TeammateTaskResult> {
    if (signal?.aborted) return this.finish("cancelled");
    this.task.status = "running";
    try {
      if (this.lifecycle.prepare) {
        await this.lifecycle.prepare(this.task, signal);
        if (signal?.aborted) return this.finish("cancelled");
      }
      const execute = this.lifecycle.execute ?? NOOP_EXECUTE;
      const output = await execute(this.task, signal);
      if (signal?.aborted) return this.finish("cancelled");
      return this.finish(this.lifecycle.successOutcome ?? "completed", undefined, typeof output === "string" ? output : undefined);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (signal?.aborted) return this.finish("cancelled", message);
      return this.finish("failed", message);
    }
  }

  private async finish(outcome: TeammateOutcome, error?: string, output?: string): Promise<TeammateTaskResult> {
    this.task.status = outcome;
    if (this.lifecycle.finalize) {
      try {
        await this.lifecycle.finalize(this.task, outcome);
      } catch {
        // Finalizer errors do not override the primary outcome.
      }
    }
    const verb = outcome === "completed" ? "Completed" : outcome === "worktree_ready" ? "Prepared worktree for" : outcome === "failed" ? "Failed" : "Cancelled";
    return { task: this.task, message: `${verb} in-process teammate task ${this.task.id}.`, error, ...(output ? { output } : {}) };
  }
}
