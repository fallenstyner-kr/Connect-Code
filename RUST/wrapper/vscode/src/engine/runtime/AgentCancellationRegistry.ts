export class AgentCancellationRegistry {
  private readonly controllers = new Map<string, AbortController>();

  create(taskId: string): AbortSignal {
    const controller = new AbortController();
    this.controllers.set(taskId, controller);
    return controller.signal;
  }

  signal(taskId: string): AbortSignal | undefined {
    return this.controllers.get(taskId)?.signal;
  }

  cancel(taskId: string, reason = "cancelled"): boolean {
    const controller = this.controllers.get(taskId);
    if (!controller) return false;
    controller.abort(reason);
    this.controllers.delete(taskId);
    return true;
  }

  clear(taskId: string): void {
    this.controllers.delete(taskId);
  }
}
