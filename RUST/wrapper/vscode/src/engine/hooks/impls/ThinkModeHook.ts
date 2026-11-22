import type { ConnectSettings } from "../../../config/schema.js";
import type { ConnectHook, UserPromptSubmitContext, HookResult } from "../types.js";

export const THINKING_BUDGET_MARKER = "__connect_thinking_budget__";
/**
 * 단계 마커 (105회차). 예산 마커와 **나란히** 낸다.
 *
 * 하나로 합치지 않는 이유: 예산은 토큰 수라 그것을 쓰는 엔진에서만 뜻이 있고, 단계는
 * 엔진 중립이다. 어느 엔진이 어느 쪽을 쓰는지는 **훅이 알 바가 아니다** — 훅은 "이
 * 프롬프트에 얼마나 생각이 필요한가" 만 답하고, 그것을 무엇으로 번역할지는 런타임과
 * provider 가 정한다. 훅에 엔진 이름이 들어가면 훅이 호스트마다 달라진다(49회차 게이트).
 */
export const THINKING_LEVEL_MARKER = "__connect_thinking_level__";

export function createThinkModeHook(settings: ConnectSettings): ConnectHook<UserPromptSubmitContext> {
  return {
    id: "think-mode",
    event: "userPromptSubmit",
    async run(ctx: UserPromptSubmitContext): Promise<HookResult | undefined> {
      const thinkMode = settings.hooks.thinkMode;
      if (!thinkMode.enabled) return undefined;

      /*
       * 화면의 5단계를 전선 단계와 예산으로 옮긴다 (105회차).
       *
       *   Off    → 애초에 `enabled: false` 라 여기까지 오지 않는다
       *   Auto   → max   (사용자 지시: "모델에서 쓸 수 있는 최대 think 모드")
       *   xHigh  → high
       *   Middle → medium
       *   Low    → low
       *   always → max   (구버전이 남긴 값. Auto 와 같이 읽는다)
       *
       * `max` 와 `high` 의 차이는 **누가 천장을 정하는가**다. `high` 는 아래 예산을 그대로
       * 요구하고, `max` 는 provider 에게 "네 천장까지" 를 맡긴다. 종전에는 Auto 도 `high` 였고
       * 예산이 모든 천장보다 커서 우연히 최대가 됐는데, 그때마다 "예산을 줄였다" 는 안내가
       * 떴다 — 의도한 동작을 교정으로 말하고 있었다.
       *
       * 예산은 단계에 맞춘 것을 쓴다. 예산과 단계를 따로 보내는 이유는 예산이 토큰 수라
       * 그것을 쓰는 엔진에서만 뜻이 있고, 단계는 엔진 중립이기 때문이다.
       */
      const graded: Record<string, { level: "low" | "medium" | "high" | "max"; budget: number }> = {
        auto: { level: "max", budget: thinkMode.alwaysBudget },
        always: { level: "max", budget: thinkMode.alwaysBudget },
        xhigh: { level: "high", budget: thinkMode.highBudget },
        medium: { level: "medium", budget: thinkMode.mediumBudget },
        // 옛 저장 값. `Settings.load` 가 이미 접지만, 이 훅은 로더를 거치지 않은 설정으로도 만들어진다.
        mid: { level: "medium", budget: thinkMode.mediumBudget },
        low: { level: "low", budget: thinkMode.minimalBudget },
      };
      /*
       * 표에 없는 값이면 `auto` 로 읽는다 (105회차).
       *
       * `Settings.load` 가 모르는 값을 이미 `auto` 로 접으므로 정상 설치에서는 여기 걸리지
       * 않는다. 그래도 `??` 를 남기는 이유는 이 훅이 `Settings.load` 를 거치지 않은 설정
       * 객체(CLI 의 `createDefaultSettings` 조합, 시험)로도 만들어지기 때문이다 — 그때
       * 사고를 통째로 잃는 것보다 기본 단계로 도는 편이 낫다.
       *
       * 종전에는 여기에 프롬프트 패턴 폴백이 있었다. `patterns.*`·`defaultBudget` 을 읽는
       * 유일한 자리였는데 도달할 수 없었고(측정: 저장값 13가지가 모두 다섯 중 하나로 접혔다),
       * 그 설정 넷은 화면에 보이면서 아무 일도 하지 않았다. 105회차에 넷 다 지웠다.
       */
      const chosen = graded[thinkMode.strategy] ?? graded.auto;
      return { inject: `${THINKING_BUDGET_MARKER}: ${chosen.budget}\n${THINKING_LEVEL_MARKER}: ${chosen.level}` };

    },
  };
}
