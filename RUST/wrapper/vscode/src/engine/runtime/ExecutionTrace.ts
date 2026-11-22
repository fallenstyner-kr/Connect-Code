/**
 * `trace-step` 발행 헬퍼 — 단위 기능 안쪽을 기록하는 공용 통로 (GUI_Plan 46 S5, G3).
 *
 * ## 로그 계약 (이 모듈을 쓰는 모든 코드에 적용)
 *
 * 1. **동작에 영향을 주지 않는다.** 반환형은 `void`. 값을 만들지도, 던지지도, 흐름을 바꾸지도
 *    않는다. `emit`이 없으면(테스트·CLI 일부 경로) 조용히 아무 일도 하지 않는다.
 * 2. **예외를 삼킨다.** 계측이 도구를 실패시키면 계측이 결함이다. 발행 중 어떤 오류가 나도
 *    호출자에게 전파하지 않는다.
 * 3. **레벨은 저장 시점에 걸린다.** 여기서는 항상 발행한다 — `trace-step`은 UI가 무시하고,
 *    영속화는 `ExecutionLogStore`가 `logging.execution.level === "trace"`일 때만 한다.
 *    발행을 막으면 레벨을 올렸을 때 과거 이벤트가 없어 재현이 불가능해진다.
 * 4. **내용을 싣지 않는다.** `detail`은 호출부가 만든 **요약**이다. 파일 본문·프롬프트·도구
 *    결과 원문·자격증명을 넣지 않는다(GUI_Plan 46 §2 D-6). 마스킹은 최후 방어선이지 허가가
 *    아니다.
 *
 * ## 왜 도구마다 직접 emit하지 않는가
 *
 * `ToolContext.emit`으로 직접 이벤트 객체를 만들면 `timestamp`·`runId`·`toolCallId` 조립이
 * 호출부마다 복제된다. 스무 곳에 복제된 조립 코드 중 하나는 반드시 필드를 빠뜨리고, 빠진
 * 필드는 상관관계가 끊긴 로그로 나타난다 — 그리고 그 사실은 로그를 분석하려는 순간에야
 * 드러난다. 조립을 한 곳에 둔다.
 */

import type { RuntimeEvent } from "./MessageTypes.js";

/** 계측이 필요한 최소 문맥. `ToolExecutionContext`가 그대로 만족한다. */
export interface TraceContext {
  emit?: (event: RuntimeEvent) => void;
  /** 어느 도구 호출의 단계인지. 없으면 단계는 run 단위로만 정렬된다. */
  toolCallId?: string;
  /** 런타임 밖에서 발행할 때의 상관키(백그라운드 job 등). 런타임 안에서는 비워 둔다. */
  runId?: string;
}

const MAX_DETAIL_CHARS = 500;

/**
 * 단계 하나를 기록한다.
 *
 * @param name  단위 기능의 이름 (도구 이름 등) — 로그에서 `name`이 된다.
 * @param fn    그 안의 어느 단계인지 (함수·국면 이름) — 로그에서 `fn`이 된다.
 * @param options.status  `ok` / `refused` / `error` 등, 단계의 결과.
 * @param options.detail  호출부가 만든 짧은 요약. 원본 값이 아니다.
 * @param options.durationMs  단계 소요 시간.
 */
export function traceStep(
  context: TraceContext | undefined,
  name: string,
  fn: string,
  options: { status?: string; detail?: string; durationMs?: number; category?: "tool" | "provider" | "mcp" | "job"; runId?: string } = {},
): void {
  const emit = context?.emit;
  if (!emit) return;
  try {
    emit({
      type: "trace-step",
      timestamp: new Date().toISOString(),
      // `runId`는 런타임이 이벤트를 내보낼 때 채운다. 비워 두면 호스트 탭이 이벤트의 runId를
      // 그대로 쓰므로 같은 런의 다른 이벤트와 같은 값이 된다. 런타임 밖에서 발행하는 쪽
      // (백그라운드 job)은 상관키를 직접 넘긴다.
      runId: options.runId ?? context?.runId ?? "",
      toolCallId: context?.toolCallId,
      name,
      fn,
      status: options.status,
      detail: options.detail === undefined ? undefined : options.detail.slice(0, MAX_DETAIL_CHARS),
      durationMs: options.durationMs,
      category: options.category,
    });
  } catch {
    // 계측이 도구를 깨뜨리지 않는다 (계약 2).
  }
}

/**
 * 한 단계를 감싸 성공/실패와 소요 시간을 함께 남긴다.
 *
 * 실패 경로에서 `traceStep`을 잊는 것이 가장 흔한 계측 누락이고, 그 누락은 정확히 분석이
 * 필요한 순간에 로그를 비운다. 여기서는 잊을 수 없다 — 예외는 다시 던져지므로 호출자의
 * 동작은 바뀌지 않는다.
 */
export async function traced<T>(
  context: TraceContext | undefined,
  name: string,
  fn: string,
  body: () => Promise<T>,
  describe?: (value: T) => string | undefined,
): Promise<T> {
  const started = Date.now();
  try {
    const value = await body();
    let detail: string | undefined;
    try {
      detail = describe?.(value);
    } catch {
      // 요약을 만드는 쪽이 실패해도 단계 기록 자체는 남긴다.
      detail = undefined;
    }
    traceStep(context, name, fn, { status: "ok", detail, durationMs: Date.now() - started });
    return value;
  } catch (error) {
    traceStep(context, name, fn, {
      status: "error",
      // 메시지만. 스택은 절대 경로를 담아 사용자 계정명을 로그에 남긴다.
      detail: error instanceof Error ? error.message : String(error),
      durationMs: Date.now() - started,
    });
    throw error;
  }
}
