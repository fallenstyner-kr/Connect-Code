/**
 * 이 프로필에 그림을 보낼 것인가 (GUI_Plan 52 D-2·B-2).
 *
 * ## 왜 이름으로 추정하지 않나
 *
 * `describeImageCapabilities` 는 `gpt-4*` 만 vision 으로 읽는다. 그 주석이 스스로 "이름이 좋은
 * 만큼만 정확하다" 고 적었고, 실제로 로컬 vision 모델(llava · qwen-vl · gemma vision …)은
 * 전부 "못 본다" 로 읽힌다. 이 앱의 주 사용처가 로컬 endpoint 이므로 그 추정은 **거의 항상
 * 틀린 쪽**이다.
 *
 * 그래서 판단의 순서를 뒤집는다: **사용자의 선언이 먼저**, 추정은 그다음.
 *
 * ## 세 값의 뜻
 *
 * · `on`  — 보낸다. 사용자가 자기 모델을 안다.
 * · `off` — 보내지 않는다. 경로만 프롬프트에 남고 모델은 `read_media_file` 로 읽을 수 있다.
 * · `auto`(기본) — **이 기계 안이면 한 번 해 보고 배운다.** 보내 보고, 이미지가 원인인 4xx 가
 *   오면 그 실행 동안만 끄고 텍스트로 다시 보낸다. 다만 endpoint 가 **원격이면 보내지 않는다**
 *   — 아래 D-6 참조.
 *
 * ## 배운 것을 설정 파일에 쓰지 않는다
 *
 * `auto` 가 실패를 배워도 그것은 **세션 메모리**에 남는다. 앱이 사용자의 설정 파일을 고치는
 * 경로를 새로 만들지 않는다 — AGENTS.md §8.3.3 이 워크스페이스 값의 자동 승격을 금지한 것과
 * 같은 이유다. 한 번 잘못 배우면 사용자가 왜 그림이 안 가는지 영원히 알 수 없게 된다.
 *
 * Log contract: none. 순수 판정 함수이고 I/O 도 부작용도 없다.
 */

import type { ServerProfile } from "../config/schema.js";

export type VisionInputMode = "auto" | "on" | "off";

export const VISION_INPUT_MODES: readonly VisionInputMode[] = ["auto", "on", "off"] as const;

export function normalizeVisionInput(value: unknown): VisionInputMode | undefined {
  return typeof value === "string" && (VISION_INPUT_MODES as readonly string[]).includes(value)
    ? (value as VisionInputMode)
    : undefined;
}

export type VisionDecision =
  | { send: true }
  | { send: false; reason: "off" | "remote-needs-consent" };

/**
 * 이 프로필로 **처음 보낼 때** 이미지 블록을 실을 것인가.
 *
 * ## 왜 `auto` 가 원격에는 안 보내나 (D-6)
 *
 * 붙여넣는 그림은 대개 **화면 캡처**다. 캡처에는 토큰·경로·사내 화면이
 * 자주 들어 있고, 그것을 원격 endpoint 로 내보내는 것은 되돌릴 수 없다. 그러니
 * **추정으로 내보내지 않는다** — 원격이면 사용자가 `on` 으로 명시해야 나간다.
 *
 * 이것은 새 확인 창이 아니라 **이미 있는 설정을 동의로 쓰는 것**이다. 호스트 셋에
 * 대화상자를 새로 만들면 세 번 만들어야 하고, 하나를 빼먹으면 그 호스트만 조용히
 * 내보낸다. 설정은 이미 세 호스트가 같이 읽는다.
 *
 * 거절은 **조용하지 않다.** 호출부가 `reason` 을 받아 화면에 적고, 경로는 그대로
 * 프롬프트에 남으므로 모델은 `read_media_file` 로 읽을 수 있다.
 */
export function decideVisionInput(
  profile: Pick<ServerProfile, "engine" | "visionInput" | "baseUrl"> | undefined,
): VisionDecision {
  if (!profile) return { send: false, reason: "off" };
  const mode = normalizeVisionInput(profile.visionInput) ?? "auto";
  if (mode === "off") return { send: false, reason: "off" };
  if (mode === "on") return { send: true };
  // auto
  if (isRemoteEndpoint(profile.baseUrl)) return { send: false, reason: "remote-needs-consent" };
  return { send: true };
}

/** 편의 래퍼 — 보내는가만 묻는 호출부용. */
export function shouldSendImages(
  profile: Pick<ServerProfile, "engine" | "visionInput" | "baseUrl"> | undefined,
): boolean {
  return decideVisionInput(profile).send;
}

/**
 * 이 endpoint 가 이 기계 밖인가.
 *
 * 판단할 수 없으면(주소가 깨졌거나 비어 있으면) **원격으로 읽는다.** 모를 때
 * 내보내는 쪽으로 기울면, 틀렸을 때 잃는 것이 되돌릴 수 없다.
 */
export function isRemoteEndpoint(baseUrl: string | undefined): boolean {
  if (!baseUrl) return true;
  let host: string;
  try {
    host = new URL(baseUrl).hostname.toLowerCase();
  } catch {
    return true;
  }
  if (host === "localhost" || host === "[::1]" || host === "::1") return false;
  // 127.0.0.0/8 전체 — 그 블록의 모든 주소가 이 기계다.
  if (/^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host)) {
    return !host.split(".").every((part) => Number(part) <= 255);
  }
  return true;
}

/**
 * 문구를 모르는 4xx 도 **한 번은** 그림 없이 다시 보낼 가치가 있는가 (56회차).
 *
 * ## 왜 필요한가
 *
 * 아래 `imageRejectionReason` 은 **알려진 문구만** 잡는다. 그 목록은 구현체 문서에서 옮긴
 * 것이지 **진짜 vision 모델로 확인한 것이 아니다** — 56회차까지 로컬 vision endpoint 를
 * 구하지 못했다. 목록에 없는 문구를 내는 provider 를 만나면 사용자는 그림을 붙일 때마다
 * 알 수 없는 오류를 받고 **왜 그런지 영원히 모른다.**
 *
 * 둘 중 더 나쁜 실패를 고른다.
 *
 * · 모르는 문구를 놓치면 → **조용하고 영구적이다.**
 * · 상관없는 4xx 를 잡으면 → 요청 한 번과 안내 한 줄을 더 쓰고, 두 번째 실패가 진짜
 *   오류를 그대로 보여 준다. 시끄럽지만 회복된다.
 *
 * 그래서 이미 이름이 붙은 실패(인증·없는 자원·한도·컨텍스트 초과)만 제외하고, 남는 4xx 는
 * 한 번 더 해 본다. 안내는 **안다고 말하지 않는다** — "거절돼 그림 없이 다시 보낸다"
 * 까지만 말한다.
 */
export function retryWithoutImagesWorthTrying(
  kind: string,
  httpStatus: number | undefined,
): boolean {
  if (httpStatus === undefined || httpStatus < 400 || httpStatus >= 500) return false;
  // 이미 이름이 붙은 실패는 그림 탓이 아니다 — 그쪽 복구가 따로 있다.
  if (kind === "context_overflow" || kind === "rate_limit" || kind === "permission") return false;
  // 인증·권한·없는 자원은 그림을 뺀다고 달라지지 않는다.
  if ([401, 402, 403, 404, 405, 408, 409, 429].includes(httpStatus)) return false;
  return true;
}

/**
 * 이 provider 오류가 **이미지 때문**인가 — 맞으면 사유를, 아니면 `undefined`.
 *
 * ## 좁게 잡는다
 *
 * 넓게 잡으면 이미지와 무관한 4xx 까지 "이미지 때문" 이라고 **단정하는 문구**가 나간다.
 * 사용자는 왜 그림이 안 갔는지 잘못 배우게 된다.
 *
 * 그래서 여기는 두 조건을 모두 요구한다: 4xx 이고, 본문이 이미지/멀티모달/content 배열을
 * 가리킬 것. 모르는 4xx 의 회복은 위 `retryWithoutImagesWorthTrying` 이 맡고, 그쪽 안내는
 * 원인을 단정하지 않는다 — **아는 것과 해 보는 것을 문구에서 구분한다.**
 */
export function imageRejectionReason(message: string, httpStatus: number | undefined): string | undefined {
  if (httpStatus === undefined || httpStatus < 400 || httpStatus >= 500) return undefined;
  const text = message.toLowerCase();
  /*
   * 관찰된 문구들:
   *   llama.cpp / vLLM  "content must be a string"  ·  "unsupported content type: image_url"
   *   Ollama            "this model does not support images"
   *   OpenAI            "Invalid content type. image_url is only supported by certain models."
   *   Anthropic         "messages.0.content.0.image: ..."
   */
  const IMAGE_SIGNALS = [
    "image_url",
    "image url",
    "multimodal",
    "vision",
    "does not support image",
    "not support images",
    "unsupported content type",
    "content must be a string",
    "invalid content type",
    "content.0.image",
  ];
  const hit = IMAGE_SIGNALS.find((signal) => text.includes(signal));
  if (!hit) return undefined;
  return hit;
}
