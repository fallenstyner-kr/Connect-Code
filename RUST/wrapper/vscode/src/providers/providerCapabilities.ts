/**
 * Which configured profile can actually do an image job (GUI_Plan 23 §11, P3-16).
 *
 * The image path had no routing at all: `imageProviderFor` took
 * `settings.activeProfileId` and stopped there. With a local chat model active
 * and an image-capable profile configured beside it, a generate job failed with
 * `IMAGE_CAPABILITY_NOT_SUPPORTED` while the profile that could have run it sat
 * unused — and the user's only remedy was to switch their whole active profile,
 * losing the chat model they chose on purpose.
 *
 * Two rules keep the routing from being a surprise:
 *
 *   1. **The active profile wins whenever it can do the job.** Switching away
 *      from the user's choice while that choice works is a change they did not
 *      ask for and cannot see.
 *   2. **When nothing is capable, the active profile is still returned.** The
 *      existing typed `IMAGE_CAPABILITY_NOT_SUPPORTED` then surfaces against a
 *      real provider, exactly as before. Routing must not turn "this model
 *      cannot generate images" into a different, vaguer failure.
 *
 * The caller must also name the *routed* profile in the remote-transfer consent
 * card. A card that says one endpoint while the bytes go to another is worse
 * than no routing at all.
 *
 * 로그 계약: 없음. 순수 선택 함수이고 I/O도 부작용도 없다.
 */

import type { ServerProfile, ThinkingDialect } from "../config/schema.js";
import type { ImageProviderCapabilities } from "./ImageGenerationProvider.js";

/** The image operations a caller can ask a profile for. */
export type ImageNeed = "generate" | "edit" | "analyze" | "remove-background" | "upscale";

export interface ImageCapabilityInput {
  engine: string;
  model: string;
  /** A separate vision model, when the caller configures one. */
  analysisModel?: string;
  /**
   * 사용자가 직접 선언한 시각 입력 가능 여부 (GUI_Plan 52 D-2).
   *
   * 이름 추정보다 **먼저** 본다. 로컬 vision 모델은 이름으로는 전부 "못 본다" 로
   * 읽히고, 이 앱의 주 사용처가 로컬 endpoint 이므로 그 추정은 거의 항상 틀린 쪽이다.
   */
  visionInput?: "auto" | "on" | "off";
  thinking?: ThinkingDialect;
}

/**
 * What a profile's engine and model imply about image work.
 *
 * This is the *single* derivation: `OpenAICompatImageProvider.getCapabilities`
 * calls it too, so the router and the provider cannot come to different
 * conclusions about the same profile — which would route a job to a provider
 * that then refuses it.
 *
 * It is inference from a model name, and it is only as good as the naming. A
 * DALL·E-compatible endpoint serving `sdxl` reads as incapable here, so the
 * router leaves the active profile alone and the user sees the same typed
 * refusal they see today. Being wrong in that direction costs a feature; being
 * wrong in the other direction would send their prompt somewhere useless.
 */
/**
 * 이 프로필이 **사고를 어떻게 켜고 끄는가**를 하나로 정한다 (105회차).
 *
 * `describeImageCapabilities` 가 이미지에 대해 하는 것과 같은 역할이다 — 라우터와 provider 가
 * 같은 프로필을 두고 다른 결론에 도달하지 못하게 파생을 한 곳에 둔다.
 *
 * 선언이 추정을 이긴다. 추정은 실측에 근거한다:
 *   anthropic 엔진 → `thinking.budget_tokens`
 *   그 외(openai-compat) → `chat_template_kwargs.enable_thinking`
 *     llama.cpp + Qwen_3.8 에서 이것만 효과가 있었다. `reasoning_effort` 는 등급 차이를
 *     만들지 못했다(low 130자 / high 148자, 잡음 수준). 그래서 추정은 켜기/끄기 방언이다.
 */
export function resolveThinkingDialect(input: { engine?: string; thinking?: ThinkingDialect }): Exclude<ThinkingDialect, "auto"> {
  const declared = input.thinking ?? "auto";
  if (declared !== "auto") return declared;
  return input.engine === "anthropic" ? "anthropic" : "enable_thinking";
}

export function describeImageCapabilities(input: ImageCapabilityInput): ImageProviderCapabilities {
  const model = input.model ?? "";
  // Only the OpenAI-compatible surface has an images endpoint here; the
  // Anthropic adapter exposes no image generation at all.
  const openAiCompatible = input.engine === "openai-compat";
  const isDalle = openAiCompatible && model.startsWith("dall-e");
  /*
   * 선언이 추정을 이긴다 (GUI_Plan 52 D-2). `auto` 일 때만 이름을 본다.
   *
   * `off` 를 이름 추정이 다시 켜지게 하지 않는 것이 중요하다 — 꺼 둔 사용자는
   * 그 모델이 그림을 못 본다는 것을 이름보다 잘 안다.
   */
  const declared = input.visionInput ?? "auto";
  const isVision = declared === "on"
    ? true
    : declared === "off"
      ? false
      : openAiCompatible && ((input.analysisModel ?? "").startsWith("gpt-4") || model.startsWith("gpt-4"));

  return {
    canGenerate: isDalle,
    // dall-e-3 has no edits endpoint.
    canEdit: isDalle && model !== "dall-e-3",
    canAnalyze: isVision,
    canRemoveBackground: false,
    canUpscale: false,
    maxOutputDimension: 1792,
    supportedFormats: ["png", "jpeg", "webp"],
  };
}

export function supportsImageNeed(capabilities: ImageProviderCapabilities, need: ImageNeed): boolean {
  switch (need) {
    case "generate":
      return capabilities.canGenerate;
    case "edit":
      return capabilities.canEdit;
    case "analyze":
      return capabilities.canAnalyze;
    case "remove-background":
      return capabilities.canRemoveBackground;
    case "upscale":
      return capabilities.canUpscale;
    default:
      return false;
  }
}

export function profileSupportsImageNeed(profile: ServerProfile, need: ImageNeed): boolean {
  return supportsImageNeed(describeImageCapabilities({ engine: profile.engine, model: profile.model }), need);
}

export interface ImageProfileSelection {
  profile: ServerProfile | undefined;
  /**
   * True when the answer is a profile other than the active one.
   *
   * The caller needs this: a routed job sends the user's prompt or image to an
   * endpoint they did not select, so the consent card has to say which.
   */
  routed: boolean;
}

/**
 * Pick the profile an image job should run against.
 *
 * Order: the active profile if it can do the job, then the first configured
 * profile that can, then the active profile anyway. See the file header for why
 * the last step is a fallback rather than an error.
 */
export function selectImageProfile(
  profiles: readonly ServerProfile[],
  activeProfileId: string,
  need: ImageNeed,
): ImageProfileSelection {
  const active = profiles.find((profile) => profile.id === activeProfileId);
  if (active && profileSupportsImageNeed(active, need)) return { profile: active, routed: false };
  const capable = profiles.find((profile) => profileSupportsImageNeed(profile, need));
  if (capable) return { profile: capable, routed: capable.id !== activeProfileId };
  return { profile: active, routed: false };
}
