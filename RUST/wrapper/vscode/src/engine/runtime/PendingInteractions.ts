import { safeDiagnosticWrite } from "./StreamWriteDeadline.js";

/**
 * 승인·질문의 **대기소** — Plan 137 D-2.
 *
 * `ToolExecutor` 는 이미 이벤트를 먼저 내보내고 같은 `requestId` 로 prompter 를 `await` 한다.
 * 즉 엔진이 답을 기다리는 자리는 이미 있었고, 없던 것은 그 자리에 답을 **넣을 방법**이었다.
 * 이 클래스가 그 자리다.
 *
 * 상태를 한 곳에 모으는 이유가 있다. 대기를 푸는 길이 셋이기 때문이다 — 답이 왔을 때,
 * 시간이 다 됐을 때, 실행이 중단됐을 때. 이것을 두 곳에 나눠 두면 서로를 모르게 되고,
 * 타임아웃이 이미 끝난 요청의 타이머를 남기거나 abort 가 대기 중인 promise 를 못 푸는
 * 종류의 결함이 생긴다.
 */

export type InteractionKind = "permission" | "question";

export interface InteractionAnswer {
  kind: InteractionKind;
  /** kind === "permission" 일 때의 결정. */
  approved?: boolean;
  /** kind === "question" 일 때의 답. */
  answer?: string;
  /** kind === "permission" 일 때: 이번 프로세스 동안 같은 도구는 다시 묻지 않는다 (VS2022 카드, 2026-11-05 사용자 결정). */
  rememberForRun?: boolean;
  /** 사람이 남긴 사유. 이벤트의 `reason` 으로 그대로 나간다. */
  reason?: string;
}

interface PendingEntry {
  kind: InteractionKind;
  resolve: (answer: InteractionAnswer | undefined) => void;
  timer?: ReturnType<typeof setTimeout>;
  detachSignal?: () => void;
}

export class PendingInteractions {
  private readonly entries = new Map<string, PendingEntry>();

  /**
   * 답을 기다린다. **`undefined` 는 "답이 없었다"** 이지 "거부" 가 아니다 — 호출자는
   * 그때 기존 비대화형 갈래로 그대로 흘러가야 한다(Plan 137 D-4). 타임아웃이 새 거부
   * 사유를 만들면 오늘과 다른 이유로 막히는 것이 되고, 그것은 이 계획이 약속한 "옵트인을
   * 끄면 한 글자도 바뀌지 않는다" 를 옵트인 안쪽에서 깨는 일이다.
   *
   * `timeoutMs` 가 0 이하이면 기다리지 않고 즉시 `undefined` 를 낸다. 무한 대기는 여기서
   * 만들 수 없다 — 호스트가 죽으면 엔진이 영원히 사는 길이기 때문이다.
   */
  register(id: string, kind: InteractionKind, timeoutMs: number, signal?: AbortSignal): Promise<InteractionAnswer | undefined> {
    if (!id) return Promise.resolve(undefined);
    if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) return Promise.resolve(undefined);
    if (signal?.aborted) return Promise.resolve(undefined);
    // 같은 id 가 두 번 등록되는 것은 호출자 결함이다. 앞의 것을 풀어 주고(좀비 방지)
    // 새 것으로 바꾼다 — 조용히 덮으면 앞의 `await` 가 영원히 남는다.
    const existing = this.entries.get(id);
    if (existing) {
      safeDiagnosticWrite(process.stderr, `[interaction] duplicate register for "${id}"; releasing the previous waiter\n`);
      this.finish(id, undefined);
    }
    return new Promise<InteractionAnswer | undefined>((resolve) => {
      const timer = setTimeout(() => this.finish(id, undefined), timeoutMs);
      /*
       * 이 타이머가 프로세스를 살려 둔다 (2026-11-06 측정, 묶음 D). 예전에는 `unref` 해서, 모델 요청 같은 다른 일이 없는 대기 — 슬래시의 승인 카드(`/undo` · `/undo --force`) — 에서는
       * 이벤트 루프가 비어 카드만 내놓고 **종료 코드 0 으로 조용히 끝났다**. 사람이 눌러도 받을 프로세스가 없었다. 대기가 실행 뒤까지 남을 걱정은 없다: `finishRun` · `abort` 가 `abortAll` 로 전부 푼다.
       */
      let detachSignal: (() => void) | undefined;
      if (signal) {
        const onAbort = () => this.finish(id, undefined);
        signal.addEventListener("abort", onAbort, { once: true });
        detachSignal = () => signal.removeEventListener("abort", onAbort);
      }
      this.entries.set(id, { kind, resolve, timer, detachSignal });
    });
  }

  /**
   * 호스트가 보낸 답을 배달한다. 등록되지 않은 id 면 `false`.
   *
   * 모르는 id 를 **조용히 버리지 않는 것**이 중요하다(Plan 137 D-6). 호스트 쪽 id 생성
   * 결함은 조용히 버리면 영원히 보이지 않는다. 다만 실행을 깨뜨리지는 않는다 — 이미
   * 타임아웃으로 처리된 뒤 늦게 도착한 답은 정상적인 경우이기 때문이다.
   */
  settle(id: string, answer: InteractionAnswer): boolean {
    const entry = this.entries.get(id);
    if (!entry) return false;
    if (entry.kind !== answer.kind) {
      safeDiagnosticWrite(process.stderr, `[interaction] kind mismatch for "${id}": waiting for ${entry.kind}, got ${answer.kind}\n`);
      return false;
    }
    this.finish(id, answer);
    return true;
  }

  /** 실행이 끝나거나 중단됐다. 대기 중인 모두를 "답 없음" 으로 푼다(Plan 137 D-7). */
  abortAll(reason: string): void {
    if (this.entries.size === 0) return;
    safeDiagnosticWrite(process.stderr, `[interaction] releasing ${this.entries.size} pending request(s): ${reason}\n`);
    for (const id of [...this.entries.keys()]) this.finish(id, undefined);
  }

  /** 시험과 진단용. */
  size(): number {
    return this.entries.size;
  }

  private finish(id: string, answer: InteractionAnswer | undefined): void {
    const entry = this.entries.get(id);
    if (!entry) return;
    this.entries.delete(id);
    if (entry.timer) clearTimeout(entry.timer);
    entry.detachSignal?.();
    entry.resolve(answer);
  }
}
