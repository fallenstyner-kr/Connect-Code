import type { ConnectSettings, ServerProfile, ThinkingDialect } from "../config/schema.js";
import { activeProfile } from "../config/schema.js";
import { resolveThinkingDialect } from "../providers/providerCapabilities.js";

/**
 * Plan 130: authoritative support state for the composer's 3-state Think Mode selector. The host
 * (not the webview) computes this because it is the only side that knows the Smart Router candidate
 * set and the hook gate state — the webview only ever sees `activeProfile.engine`.
 */
export type ThinkModeAvailability = "supported" | "conditional" | "unsupported" | "blocked";

export type ThinkModeReason =
  | "anthropic"
  | "smart-router-mixed"
  | "openai-compat"
  | "hook-pipeline-disabled"
  | "hook-id-disabled"
  /** 후보 방언이 전부 `off` — 이 프로필들은 사고를 켤 손잡이가 없다 (105회차). */
  | "dialect-off"
  /** 켜기/끄기만 구분하는 방언이 섞여 있다 — 등급이 "켬" 으로 내려앉는다 (105회차). */
  | "dialect-binary";

export interface ThinkModeViewState {
  /**
   * 화면의 다섯 값 (105회차). 구버전이 남긴 `strategy: "always"` 는 `xhigh` 로 읽는다 —
   * 사용자 확정("always 도 최고 단계")이고, 화면에 없는 값을 보내면 셀렉터가 빈칸이 된다.
   */
  configuredMode: "off" | "auto" | "xhigh" | "medium" | "low";
  alwaysBudget: number;
  availability: ThinkModeAvailability;
  reason: ThinkModeReason;
  appliesTo: "next-run";
}

/**
 * Mirrors `ProviderFactory.createSmartRouter()`'s candidate resolution (Plan 121 §3.4) without
 * importing it: when candidateProfileIds resolve to zero known profiles, it falls back to the
 * active profile — same as the router does — so this view state never disagrees with what a run
 * would actually select. Kept as a local copy (not a shared export) so this UI-only helper carries
 * no dependency on the provider construction path (Plan 130 §4 explicitly rules out refactoring it).
 */
function resolveCandidateProfiles(settings: ConnectSettings): ServerProfile[] {
  if (!settings.smartRouter.enabled) {
    return [activeProfile(settings)];
  }
  const candidateIds = settings.smartRouter.candidateProfileIds.length > 0
    ? settings.smartRouter.candidateProfileIds
    : [settings.activeProfileId];
  const profiles = candidateIds
    .map((id) => settings.profiles.find((profile) => profile.id === id))
    .filter((profile): profile is ServerProfile => !!profile);
  return profiles.length > 0 ? profiles : [activeProfile(settings)];
}

export function resolveThinkModeViewState(settings: ConnectSettings): ThinkModeViewState {
  const thinkMode = settings.hooks.thinkMode;
  const configuredMode: ThinkModeViewState["configuredMode"] = !thinkMode.enabled
    ? "off"
    : thinkMode.strategy === "always"
      ? "xhigh"
      : thinkMode.strategy === "xhigh" || thinkMode.strategy === "medium" || thinkMode.strategy === "low"
        ? thinkMode.strategy
        : "auto";
  const base = { configuredMode, alwaysBudget: thinkMode.alwaysBudget, appliesTo: "next-run" as const };

  // 1. Hook gate: mirrors createRuntimeEnvironment's executor-construction condition and
  // HookRegistry.isDisabled's exact-id/"*" check, without instantiating either.
  if (!settings.hooks.enabled && !settings.secondBrain.enabled) {
    return { ...base, availability: "blocked", reason: "hook-pipeline-disabled" };
  }
  const disabled = settings.hooks.disabled ?? [];
  if (disabled.includes("think-mode") || disabled.includes("*")) {
    return { ...base, availability: "blocked", reason: "hook-id-disabled" };
  }

  /*
   * 2/3. 105회차: 판정 기준이 **엔진에서 방언으로** 바뀌었다.
   *
   * 그 전에는 "openai-compat = 전부 unsupported" 였고, 그것이 참이었다 — 그 provider 에는
   * 사고를 켤 파라미터가 아예 없었기 때문이다. 이제는 방언대로 켤 수 있으므로 엔진으로
   * 판정하면 화면이 "해당 없음" 이라는 거짓을 말한다.
   *
   * 남는 구분은 **표현력**이다: `enable_thinking` 은 켜기/끄기만 구분하므로 xHigh/Middle/Low
   * 가 "켬" 하나로 내려앉는다. 그것을 조용히 하지 않고 `conditional` 배지로 말한다.
   */
  const dialects = resolveCandidateProfiles(settings)
    .map((profile): ThinkingDialect => resolveThinkingDialect(profile));
  if (dialects.every((dialect) => dialect === "off")) {
    return { ...base, availability: "unsupported", reason: "dialect-off" };
  }
  if (dialects.some((dialect) => dialect === "enable_thinking" || dialect === "off")) {
    return { ...base, availability: "conditional", reason: "dialect-binary" };
  }
  const engines = resolveCandidateProfiles(settings).map((profile) => profile.engine);
  if (engines.every((engine) => engine === "anthropic")) {
    return { ...base, availability: "supported", reason: "anthropic" };
  }
  return { ...base, availability: "supported", reason: "smart-router-mixed" };
}
