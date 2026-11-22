/**
 * Process-wide registry of in-flight background workers. Both the initial enqueue path
 * (`enqueueBackgroundAgentWork`) and `background_cancel` consult this singleton so that
 * a user-issued cancel can interrupt the SubagentRunner mid-flight via the recorded
 * AbortSignal, rather than only flipping the persisted WorkerTaskRecord status (which
 * the still-running worker would otherwise overwrite on completion).
 *
 * Each in-flight worker registers under *both* the WorkerTaskRecord.id and the linked
 * ParallelAgentTask.id, pointing to the same AbortController. That way cancel calls
 * accept whichever identifier the caller happens to remember.
 */
class BackgroundCancellationRegistry {
  private readonly controllers = new Map<string, AbortController>();

  registerPair(workerTaskId: string, agentTaskId: string): AbortSignal {
    const controller = new AbortController();
    this.controllers.set(workerTaskId, controller);
    this.controllers.set(agentTaskId, controller);
    return controller.signal;
  }

  cancel(id: string, reason = "background_cancel"): boolean {
    const controller = this.controllers.get(id);
    if (!controller) return false;
    controller.abort(reason);
    // Abort propagates through the shared signal; remove both alias entries so a second
    // cancel call on the partner id sees this state as already cancelled rather than
    // re-firing abort on a discarded controller.
    for (const [key, value] of this.controllers) {
      if (value === controller) this.controllers.delete(key);
    }
    return true;
  }

  clearPair(workerTaskId: string, agentTaskId: string): void {
    this.controllers.delete(workerTaskId);
    this.controllers.delete(agentTaskId);
  }

  isCancelled(id: string): boolean {
    const controller = this.controllers.get(id);
    return controller?.signal.aborted === true;
  }
}

export const backgroundCancellationRegistry = new BackgroundCancellationRegistry();
