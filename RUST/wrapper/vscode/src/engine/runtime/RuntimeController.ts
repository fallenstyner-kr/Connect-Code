import { existsSync } from "node:fs";
import { lstat, readFile, readdir, rename, unlink, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createId } from "./AtomicFile.js";
import { normalizeControlResponses } from "./ControlDirectives.js";
import { PendingInteractions } from "./PendingInteractions.js";
import { isPromptClientId, promptClientIdsOf, PromptQueue, type QueuedPrompt, type QueuedPromptMode } from "./PromptQueue.js";
import { safeDiagnosticWrite } from "./StreamWriteDeadline.js";
import { withOperationDeadline } from "./OperationDeadline.js";

export interface RuntimeControllerOptions {
  interruptMode?: QueuedPromptMode;
  queueControlFile?: string;
  queueControlInbox?: string;
  outputFormat?: "tty" | "json" | "webview";
  onQueueEvent?: (event: RuntimeQueueEvent) => void;
  /**
   * Optional hook for TTY line routing. When provided, startTtyInputReader() calls this
   * instead of attaching directly to process.stdin, allowing a StdinArbiter to own the
   * TTY and route lines to either prompt queues or the control handler.
   * The hook receives the line handler and returns a cleanup function (called by stopInputs).
   */
  onTtyLineSetup?: (handleLine: (line: string) => void) => () => void;
  /**
   * Plan 137: 승인·질문 대기소를 밖에서 건넨다. 주지 않으면 컨트롤러가 자기 것을 만든다.
   * CLI 는 승인 핸들러를 컨트롤러보다 먼저 만들기 때문에 이 주입이 필요하다.
   */
  pendingInteractions?: PendingInteractions;
}

export type RuntimeQueueEvent =
  | { type: "queue"; action: "added" | "removed" | "drained" | "cleared"; item: QueuedPrompt; size: number }
  | { type: "queue"; action: "injected" | "abort-redirect"; item: QueuedPrompt; size: number }
  // `returnedIds`: 돌려준 지시 중 화면이 붙인 id 가 있는 것(R183-07 2차 검토 N2) — 호스트가 웹뷰에 함께 알려 그 말풍선만 거두게 한다.
  | { type: "queue"; action: "cancelled-all"; size: number; returned?: string[]; returnedIds?: string[] };

/**
 * Plan 122 RC-04: thrown by {@link RuntimeController.startRun} when a run is already active on this
 * controller. The previous run's AbortController is preserved (the guard throws before reassigning),
 * so an accidental re-entrant start surfaces as a typed busy instead of silently overwriting — and
 * thereby losing Stop control of — the in-flight run.
 */
export class RuntimeBusyError extends Error {
  readonly code = "runtime-busy";
  constructor(message = "A run is already active on this RuntimeController") {
    super(message);
    this.name = "RuntimeBusyError";
  }
}

export class RuntimeController {
  readonly queue = new PromptQueue();
  /**
   * Plan 137: 승인·질문의 대기소. 조종 채널의 `responses` 가 여기로 배달되고, CLI 의
   * 두 핸들러가 여기서 기다린다. 컨트롤러가 갖는 이유는 수명이 같아서다 — 조종 폴링을
   * 멈추거나 실행이 끝나면 대기도 함께 풀려야 한다.
   */
  readonly pendingInteractions: PendingInteractions;
  currentRunId?: string;
  private activeAbort?: AbortController;
  private activeSteer?: (text: string) => void;
  private ttyStop?: () => void;
  private controlStop?: () => void;

  constructor(private readonly options: RuntimeControllerOptions = {}) {
    // 주입을 허용하는 이유는 CLI 의 생성 순서 때문이다 — 승인 핸들러가 컨트롤러보다 먼저
    // 만들어지므로, 같은 대기소를 양쪽에 건네려면 밖에서 만든 것을 받을 수 있어야 한다.
    this.pendingInteractions = this.options.pendingInteractions ?? new PendingInteractions();
    for (const action of ["added", "removed", "drained", "cleared"] as const) {
      this.queue.on(action, (item) => this.options.onQueueEvent?.({ type: "queue", action, item, size: this.queue.list().length }));
    }
  }

  startRun(onSteer?: (text: string) => void): AbortSignal {
    // Plan 122 RC-04: refuse to overwrite an active run. Every legitimate caller pairs startRun with a
    // finishRun in a finally (and runChatInput re-entry is already blocked by isRunning()), so reaching
    // here with activeAbort set is a re-entrancy bug — surface it as typed busy rather than dropping the
    // prior AbortController (which would make the in-flight run unstoppable).
    if (this.activeAbort) throw new RuntimeBusyError();
    this.activeAbort = new AbortController();
    this.activeSteer = onSteer;
    return this.activeAbort.signal;
  }

  finishRun(): void {
    this.activeAbort = undefined;
    this.activeSteer = undefined;
    this.currentRunId = undefined;
    // Plan 137 D-7: 실행이 끝났는데 승인을 기다리는 promise 가 남으면 좀비다. 답이 올 수
    // 있는 실행 자체가 없어졌으므로 "답 없음" 으로 푼다.
    this.pendingInteractions.abortAll("run finished");
  }

  /**
   * `reason` 은 사람이 누른 멈춤이 아닐 때만 준다(QA1029 CLI-BUG-012) — 예: lease 를 잃은 호스트가 `LeaseLostError` 를
   * 싣는다. 받는 쪽(`leaseLostFromSignal`)은 그것으로 user_cancelled 가 아닌 참 사유를 적는다. 주지 않으면 종전과 같다.
   */
  abort(reason?: Error): void {
    if (reason) this.activeAbort?.abort(reason);
    else this.activeAbort?.abort();
    // 중단은 대기도 끊는다. 이것이 없으면 사용자가 멈춤을 눌러도 승인 대기 중인 도구가
    // 타임아웃까지 남아 실행이 끝나지 않는다.
    this.pendingInteractions.abortAll("run aborted");
  }

  isRunning(): boolean {
    return Boolean(this.activeAbort);
  }

  /**
   * 지금 실행이 끼워 넣기(`inject`)를 받을 수 있나 (2026-10-17).
   *
   * 실행 중이어도 조종 함수 없이 열린 실행(예: 데스크톱의 `/plan-execute` — 단계마다 런타임이 따로 생긴다)은
   * 끼워 넣을 곳이 없어 `submit` 이 대기열로 보낸다. 호출자가 "끼워 넣었다" 고 답하지 않게 이것으로 가린다.
   */
  canSteer(): boolean {
    return Boolean(this.activeAbort && this.activeSteer);
  }

  enqueue(text: string, mode: QueuedPromptMode = this.options.interruptMode ?? "queue", model?: string): QueuedPrompt {
    return this.queue.enqueue(text, normalizeMode(mode), model);
  }

  /** `clientId`: 화면이 이 지시에 붙인 id(`PromptQueue.QueuedPrompt.clientId`). 모양이 틀리면 버린다. */
  submit(text: string, mode: QueuedPromptMode = this.options.interruptMode ?? "queue", model?: string, clientId?: string): QueuedPrompt | undefined {
    const normalized = normalizeMode(mode);
    const id = isPromptClientId(clientId) ? clientId : undefined;
    /*
     * 텍스트 없는 중단 — Plan 141 ②-C. 멈추기만 하고 <b>큐에는 아무것도 넣지 않는다.</b>
     *
     * 빈 프롬프트를 큐에 넣으면 실행이 끊긴 뒤 곧바로 빈 차례가 하나 돌아간다. 사용자는
     * 멈춤을 눌렀는데 모델이 다시 말을 시작하는 것을 본다.
     */
    if (!text.trim()) {
      if (normalized !== "abort-redirect" || !this.activeAbort) return undefined;
      /*
       * 멈춤은 대기열도 돌리지 않는다 — VS Code 와 같은 뜻 (2026-11-04 QA BUG-009 · BUG-013). 이 길은 VS2022 의 중지 버튼뿐이다. 놔두면 멈춘 직후 대기 중이던 지시가 다음 차례로 돌아, 사용자는 멈춤을 눌렀는데
       * 일이 계속되는 것을 본다. 사람이 친 글은 호스트가 입력칸으로 되돌리도록 사건에 싣고, 체계가 넣은 항목은 버린다.
       */
      const returnedItems = this.queue.list().filter((item) => !item.skipKeywordGate);
      const returned = returnedItems.map((item) => item.text);
      const returnedIds = returnedItems.flatMap(promptClientIdsOf);
      this.queue.clear();
      if (returned.length > 0) this.options.onQueueEvent?.({ type: "queue", action: "cancelled-all", size: 0, returned, returnedIds });
      this.activeAbort.abort();
      this.pendingInteractions.abortAll("사용자가 실행을 멈췄다");
      // 큐에 넣은 것이 없으니 넣었다는 사건은 내지 않는다.
      // 화면에는 중단된 실행 자체의 끝(`streamEnd`)이 도착하므로 잃는 정보가 없다.
      return undefined;
    }
    if (normalized === "inject" && this.activeSteer) {
      const item = createQueuedPrompt(text, normalized, model);
      this.activeSteer(item.text);
      this.options.onQueueEvent?.({ type: "queue", action: "injected", item, size: this.queue.list().length });
      return item;
    }
    if (normalized === "abort-redirect" && this.activeAbort) {
      const item = this.queue.enqueueFront(text, normalized, model, false, id);
      this.activeAbort.abort();
      /*
       * 대기도 끊는다 — Plan 141 ②-C.
       *
       * `abort()` 에는 이 줄이 있었는데 여기에는 없었다. 그런데 **중지 버튼이 타는 길은
       * 이쪽이다**(호스트는 조종 파일에 `abort-redirect` 를 쓴다). 그래서 승인 카드가 떠
       * 있는 동안 중지를 누르면 신호만 날아가고 도구는 승인 promise 에 그대로 매달려 있었다.
       *
       * 실측(20초 타임아웃으로 재현): 중지를 보낸 뒤 실행이 끝나기까지 **21.4초** 가 걸렸다 —
       * 끝낸 것은 중지가 아니라 타임아웃이었다. 기본값 300초에서는 사용자가 죽은 중지 버튼을
       * 5분 동안 바라본다.
       */
      this.pendingInteractions.abortAll("사용자가 실행을 돌렸다");
      this.options.onQueueEvent?.({ type: "queue", action: "abort-redirect", item, size: this.queue.list().length });
      return item;
    }
    return this.queue.enqueue(text, normalized, model, false, id);
  }

  cancelQueue(): number {
    const count = this.queue.clear();
    this.options.onQueueEvent?.({ type: "queue", action: "cancelled-all", size: this.queue.list().length });
    return count;
  }

  startInputs(): void {
    /*
     * 갈림의 기준은 **사람이 키보드 앞에 있는가** 다 — 형식 이름이 아니다.
     *
     * `tty` 만 사람이 터미널에 직접 친다. `json` 과 `webview`(Plan 141 ②-B)는 둘 다 호스트가
     * 자식 프로세스로 띄운 경우이고, 그때 들어오는 유일한 통로는 조종 파일이다.
     *
     * 이 조건이 `=== "json"` 으로 남아 있으면 `webview` 실행에서 폴링이 켜지지 않고,
     * **중지 버튼과 승인 왕복(Plan 137)이 조용히 죽는다** — 화면은 멀쩡해 보이는데 눌러도
     * 아무 일이 없는 종류의 결함이다.
     */
    if (this.options.outputFormat === "tty" || this.options.outputFormat === undefined) this.startTtyInputReader();
    else this.startControlFilePolling();
  }

  stopInputs(): void {
    this.ttyStop?.();
    this.ttyStop = undefined;
    this.controlStop?.();
    this.controlStop = undefined;
  }

  controlFilePath(): string {
    return this.options.queueControlFile ?? path.join(os.homedir(), ".connect-code", "control", `${process.pid}.json`);
  }

  private startTtyInputReader(): void {
    if (!process.stdin.isTTY || this.ttyStop) return;
    const handler = (line: string) => this.handleLine(line.trim());
    if (this.options.onTtyLineSetup) {
      this.ttyStop = this.options.onTtyLineSetup(handler);
      return;
    }
    let buffer = "";
    const onData = (chunk: string) => {
      buffer += chunk;
      let index = buffer.indexOf("\n");
      while (index >= 0) {
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        this.handleLine(line);
        index = buffer.indexOf("\n");
      }
    };
    process.stdin.setEncoding("utf8");
    process.stdin.on("data", onData);
    process.stdin.resume();
    this.ttyStop = () => process.stdin.off("data", onData);
  }

  private startControlFilePolling(): void {
    if (this.controlStop) return;
    let stopped = false;
    let pendingTimer: ReturnType<typeof setTimeout> | undefined;
    let currentTickAbort: AbortController | undefined;
    let drainInProgress = false;
    let pollFailures = 0; // rate-limit: log only the first failure of a streak, stay quiet until recovery
    const scheduleNext = (): void => {
      if (stopped || drainInProgress) return;
      // Re-arming is now reachable from two places — the normal drain completion
      // and the failure path below — and they can both run for one failed tick.
      // Without this, the second call orphans the first timer instead of
      // replacing it, leaving two tick chains where there should be one.
      if (pendingTimer) clearTimeout(pendingTimer);
      // `tick` is async, so a bare timer callback drops its rejection on the
      // floor and Node's default turns that into a dead process. Everything
      // inside `tick` past the first await is already guarded; this covers the
      // synchronous head (building the deadline, starting the drain).
      pendingTimer = setTimeout(() => void tick().catch(reportTickFailure), 250);
      const unref = (pendingTimer as unknown as { unref?: () => void }).unref;
      if (typeof unref === "function") unref.call(pendingTimer);
    };
    /**
     * A control tick that fails outside its own try must not end the process.
     *
     * The loop re-arms itself, so reporting once and continuing is the same
     * shape the poll-failure path below already uses.
     */
    const reportTickFailure = (err: unknown): void => {
      safeDiagnosticWrite(process.stderr, `[control] poll tick failed: ${err instanceof Error ? err.message : String(err)}\n`);
      drainInProgress = false;
      scheduleNext();
    };
    const tick = async () => {
      if (stopped) return;
      if (drainInProgress) return;
      drainInProgress = true;
      currentTickAbort = new AbortController();
      let resolvePhysical: (() => void) | undefined;
      const physicalDone = new Promise<void>((resolve) => { resolvePhysical = resolve; });
      const operation = withOperationDeadline(
        { stage: "runtime-control.poll", timeoutMs: 5_000, signal: currentTickAbort.signal },
        (signal) => {
          // Start the physical drain inside the deadline callback so the
          // callback's abort signal reaches every post-I/O guard. The deadline
          // only bounds the caller; ownership is released after the real drain
          // settles, preventing overlap with a late filesystem completion.
          const physical = this.drainControlFile(signal);
          physical.then(() => resolvePhysical?.(), () => resolvePhysical?.());
          return physical;
        },
      );
      void physicalDone.then(() => {
        drainInProgress = false;
        currentTickAbort = undefined;
        scheduleNext();
      });
      try {
        await operation;
        pollFailures = 0;
      } catch (err) {
        /*
         * A stop we asked for is not a failure (53회차 QA R53-H).
         *
         * `controlStop()` aborts the in-flight drain with `CONTROL_POLL_STOPPED`, and that abort
         * lands here — so every ordinary CLI run ended by printing
         *
         *     [control] poll drain failed: CONTROL_POLL_STOPPED
         *
         * to stderr. Piped into a script, each successful run looked like a failed one.
         *
         * Only this one case is silenced, and only while stopping. A real poll failure still gets
         * its line: that report exists so a control file nobody can read does not vanish quietly.
         */
        const stopping = stopped || (err instanceof Error && err.message === "CONTROL_POLL_STOPPED");
        if (pollFailures === 0 && !stopping) {
          safeDiagnosticWrite(process.stderr, `[control] poll drain failed: ${err instanceof Error ? err.message : String(err)}\n`);
        }
        pollFailures += 1;
      }
    };
    void tick().catch(reportTickFailure);
    this.controlStop = () => {
      stopped = true;
      currentTickAbort?.abort(new Error("CONTROL_POLL_STOPPED"));
      if (pendingTimer !== undefined) {
        clearTimeout(pendingTimer);
        pendingTimer = undefined;
      }
    };
  }

  private async drainControlFile(signal?: AbortSignal): Promise<void> {
    // First, drain any per-prompt files in the inbox directory. This race-free path is
    // preferred for external writers that want to avoid the truncate-after-read race.
    await this.drainControlInbox(signal).catch(() => undefined);
    throwIfControlAborted(signal);
    const file = this.controlFilePath();
    /*
     * 제어 파일 자리에 **폴더**가 있으면 손대지 않는다 — QA v52 (BUG-052-03).
     *
     * 아래 `rename` 은 "파일을 원자적으로 치워 두고 읽는다" 는 뜻인데, 그 자리가 폴더여도
     * 이름 바꾸기는 성공한다. 실측: `--queue-control-file <폴더>` 한 번에 그 폴더가
     * `<폴더>.processing-<id>.json` 이 됐다(내용은 그대로였지만 경로에서는 사라졌다).
     * 뒤이어 `unlink` 까지 부르는데, 폴더라 실패하고 그 실패는 삼켜진다 — 즉 **지우려는
     * 시도까지 했다.**
     *
     * 제어 파일은 호스트가 정하기도 하고 사람이 손으로 주기도 한다. 어느 쪽이든 폴더를
     * 가리키는 것은 **오타이지 명령이 아니다.** 조용히 넘어가고, 다음 순회에서 다시 본다 —
     * 사용자가 그 자리에 제대로 된 파일을 놓으면 그때부터 동작한다.
     */
    const stats = await lstat(file).catch(() => undefined);
    if (stats && !stats.isFile()) return;
    // Rename before read: moves the file atomically so a concurrent external writer cannot
    // race the read → truncate window and lose a freshly written prompt.
    const processing = `${file}.${createId("processing")}.json`;
    const renamed = await rename(file, processing).then(() => true).catch(() => false);
    if (!renamed) {
      throwIfControlAborted(signal);
      return;
    }
    // 새 지시가 그 사이 같은 이름으로 왔으면 덮지 않는다 — 이 파일 하나는 건지지 못한다(호스트는 inbox 를 쓰므로 여기 오지 않는다).
    await putBackIfStopped(processing, existsSync(file) ? undefined : file, undefined, signal);
    const raw = await readFile(processing, "utf8").catch(() => "");
    await putBackIfStopped(processing, existsSync(file) ? undefined : file, undefined, signal);
    await unlink(processing).catch(() => undefined);
    await putBackIfStopped(processing, existsSync(file) ? undefined : file, raw, signal);
    if (!raw.trim()) return;
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch (error) {
      const backup = `${file}.${createId("broken")}.json`;
      await writeFile(backup, raw, "utf8").catch(() => undefined);
      safeDiagnosticWrite(process.stderr, `control file parse failed; preserved raw input at ${backup}: ${error instanceof Error ? error.message : String(error)}\n`);
      return;
    }
    this.deliverControlResponses(parsed);
    const prompts = normalizeControlPrompts(parsed, this.options.interruptMode ?? "queue");
    for (const prompt of prompts) {
      throwIfControlAborted(signal);
      this.submit(prompt.text, prompt.mode, prompt.model, prompt.id);
    }
  }

  /**
   * Plan 137: `responses` 를 대기소로 배달한다.
   *
   * 프롬프트보다 **먼저** 부른다. 한 파일에 승인과 `abort-redirect` 가 같이 왔다면, 답을
   * 먼저 주어 기다리던 도구를 풀고 그 다음에 중단이 오는 것이 순서상 맞다. 반대로 하면
   * 중단이 대기를 먼저 끊어 답이 갈 곳을 잃는다.
   */
  private deliverControlResponses(parsed: unknown): void {
    for (const response of normalizeControlResponses(parsed)) {
      if (this.pendingInteractions.settle(response.id, response.answer)) continue;
      // Plan 137 D-6: 조용히 버리지 않는다. 다만 실행을 깨뜨리지도 않는다 — 타임아웃으로
      // 이미 처리된 뒤 늦게 도착한 답은 정상적인 경우다.
      safeDiagnosticWrite(process.stderr, `[control] response for unknown or already-settled id "${response.id}" (${response.answer.kind})\n`);
    }
  }

  controlInboxPath(): string {
    return this.options.queueControlInbox ?? path.join(path.dirname(this.controlFilePath()), `${path.basename(this.controlFilePath(), ".json")}.inbox`);
  }

  private async drainControlInbox(signal?: AbortSignal): Promise<void> {
    const inbox = this.controlInboxPath();
    if (!existsSync(inbox)) return;
    const names = await readdir(inbox).catch(() => [] as string[]);
    throwIfControlAborted(signal);
    const ready = names.filter((name) => name.endsWith(".json") && !name.startsWith(".")).sort();
    for (const name of ready) {
      const full = path.join(inbox, name);
      const processed = `${full}.processed`;
      // Rename first so a concurrent writer cannot race the read-then-delete cycle.
      const renamed = await rename(full, processed).then(() => true).catch(() => false);
      if (!renamed) {
        throwIfControlAborted(signal);
        continue;
      }
      await putBackIfStopped(processed, full, undefined, signal);
      const raw = await readFile(processed, "utf8").catch(() => "");
      await putBackIfStopped(processed, full, undefined, signal);
      await unlink(processed).catch(() => undefined);
      await putBackIfStopped(processed, full, raw, signal);
      if (!raw.trim()) continue;
      let parsed: unknown;
      try {
        parsed = JSON.parse(raw);
      } catch (error) {
        const backup = path.join(inbox, `${createId("broken")}.json`);
        await writeFile(backup, raw, "utf8").catch(() => undefined);
        safeDiagnosticWrite(process.stderr, `control inbox parse failed for ${name}; preserved raw at ${backup}: ${error instanceof Error ? error.message : String(error)}\n`);
        continue;
      }
      this.deliverControlResponses(parsed);
      const prompts = normalizeControlPrompts(parsed, this.options.interruptMode ?? "queue");
      for (const prompt of prompts) {
        throwIfControlAborted(signal);
        this.submit(prompt.text, prompt.mode, prompt.model, prompt.id);
      }
    }
  }

  private handleLine(line: string): void {
    if (!line) return;
    if (line === "/cancel-queue") {
      this.cancelQueue();
      return;
    }
    if (line.startsWith("/q ")) {
      this.submit(line.slice(3).trim(), "queue");
      return;
    }
    if (line.startsWith("/i ")) {
      this.submit(line.slice(3).trim(), "inject");
      return;
    }
    if (line.startsWith("/r ")) {
      this.submit(line.slice(3).trim(), "abort-redirect");
      return;
    }
    this.submit(line, this.options.interruptMode ?? "queue");
  }
}

/**
 * 드레인 도중 중단이면 옮겨 둔 지시를 제자리로 돌리고 던진다 (독립 검토 C M2). 예전에는 이름을 바꾼 뒤나 지운 뒤에 던져, 실행 끝과 겹친 틱의 지시가 `submit` 에 닿지 못하고 사라졌다 —
 * 웹뷰에는 "queued" 가 떠 있는데 실행되지 않았고, 호스트의 `TakeUnreadPrompts` 도 `.json` 만 보므로 건지지 못했다. 되돌려 두면 호스트가 건지거나 다음 드레인이 읽는다.
 * 이 뒤로는 `submit` 까지 await 가 없어 중단이 끼어들지 못하므로, 같은 지시가 두 번 들어가는 길은 없다.
 *
 * @param original 없으면 되돌리지 않는다(그 자리에 새 파일이 있다).
 * @param raw 이미 지운 뒤라면 그 내용. 없으면 `moved` 를 옮긴다.
 */
export async function putBackIfStopped(moved: string, original: string | undefined, raw: string | undefined, signal: AbortSignal | undefined): Promise<void> {
  if (!signal?.aborted) return;
  if (original) {
    // 삼키면 Windows 잠금에서 지시가 `.processed` 로 남아 조용히 사라진다. 경로는 찍지 않는다 (묶음 D 재검토 L-8).
    const lost = (error: unknown) => safeDiagnosticWrite(process.stderr, `[control] a queued instruction could not be returned after the stop (${(error as NodeJS.ErrnoException)?.code ?? "unknown error"}); it is left as ${path.basename(moved)}\n`);
    if (raw === undefined) {
      await rename(moved, original).catch(lost);
    } else if (raw.trim()) {
      // 다 쓴 뒤에야 `.json` 으로 보인다 — 호스트의 쓰기(`ControlFile.WriteJson`)와 같은 규칙.
      const temp = `${original}.${createId("returned")}.tmp`;
      await writeFile(temp, raw, "utf8").then(() => rename(temp, original)).catch(lost);
    }
  }
  throwIfControlAborted(signal);
}

function throwIfControlAborted(signal: AbortSignal | undefined): void {
  if (signal?.aborted) throw signal.reason instanceof Error ? signal.reason : new Error("CONTROL_POLL_ABORTED");
}

function createQueuedPrompt(text: string, mode: QueuedPromptMode, model?: string): QueuedPrompt {
  return {
    id: createId("queued"),
    text: text.trim(),
    enqueuedAt: new Date().toISOString(),
    mode,
    model,
  };
}

/** 조종 파일의 `prompts` 를 읽는다. `id` 는 화면이 붙인 지시 id 로, 모양이 맞을 때만 싣는다(R183-07 검토 후속 — VS2022 경로). */
export function normalizeControlPrompts(value: unknown, fallbackMode: QueuedPromptMode): Array<{ text: string; mode: QueuedPromptMode; model?: string; id?: string }> {
  const items = Array.isArray(value)
    ? value
    : value && typeof value === "object" && Array.isArray((value as { prompts?: unknown }).prompts)
      ? (value as { prompts: unknown[] }).prompts
      : [value];
  return items
    .map((item) => {
      if (typeof item === "string") return { text: item, mode: fallbackMode };
      if (!item || typeof item !== "object") return undefined;
      const record = item as Record<string, unknown>;
      const mode = normalizeMode(record.mode, fallbackMode);
      const text = typeof record.text === "string" ? record.text.trim() : "";
      /*
       * **텍스트 없는 중단을 허용한다** — Plan 141 ②-C.
       *
       * `abort-redirect` 는 "멈춰라" 와 "멈추고 이걸 해라" 둘 다에 쓰인다. 앞쪽에는 텍스트가
       * 없는 것이 정상인데, 여기서 빈 것을 버리는 바람에 **중지가 엔진에 닿지 못했다.**
       *
       * 호스트가 회피하려 한 흔적이 남아 있다 — `ControlFile.WriteAbort` 는 공백 한 칸을
       * 보내며 "엔진의 submit 이 공백을 버리므로 한 칸을 준다" 고 적어 두었다. 그런데 이 줄이
       * **trim 을 먼저 하므로** 한 칸도 빈 것이다. 그래서 VS2022 의 중지 버튼은 한 번도
       * 동작하지 않았다(실측: 중지 뒤 21.4초, 끝낸 것은 타임아웃이었다).
       *
       * 진짜 텍스트를 보내게 하는 것은 답이 아니다 — 그 텍스트가 **다음 차례의 프롬프트로
       * 큐에 들어간다.** 사용자가 멈추기만 했는데 하지 않은 말이 대화에 남는다.
       */
      if (!text && mode !== "abort-redirect") return undefined;
      return { text, mode, model: typeof record.model === "string" && record.model.trim() ? record.model.trim() : undefined, id: isPromptClientId(record.id) ? record.id : undefined };
    })
    .filter((item): item is { text: string; mode: QueuedPromptMode; model?: string; id?: string } => Boolean(item));
}

function normalizeMode(value: unknown, fallback: QueuedPromptMode = "queue"): QueuedPromptMode {
  return value === "inject" || value === "abort-redirect" || value === "queue" ? value : fallback;
}
