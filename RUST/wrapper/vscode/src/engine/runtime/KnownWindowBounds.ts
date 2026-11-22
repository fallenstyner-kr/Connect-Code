import type { ContextWindowSettings, ServerProfile } from "../../config/schema.js";
import { defaultSecretRef, type ApiKeyStore } from "../../config/SecretStore.js";
import { ServerCapabilityStore, serverCapabilityKey } from "../../providers/ServerCapabilityProbe.js";
import { ContextWindowRegistry, providerConfigDigest } from "./ContextWindowRegistry.js";

/**
 * 런타임 밖의 압축 진입점이 쓰는 "이미 아는 창" — Plan 167 리뷰 M-10.
 *
 * 런타임 입구(`ConversationRuntime`)는 실행마다 두 값을 보고 창을 정한다: 서버가 알린 창(서버 계측 캐시 — `ServerCapabilityProbe`
 * 가 쓰는 같은 `ServerCapabilityStore`)과 넘침에서 학습한 창(`ContextWindowRegistry`). `/compact`(`Session.compact`)와 계획 단계
 * 경계 압축(`PlanOrchestrator`)은 런타임 밖이라 둘을 넘기지 않았고, 서버가 32K 를 알리는데 "window 200000" 으로 판단했다.
 *
 * **조회만 한다 — 탐침을 보내지 않는다.** 캐시에 없으면 "모름"이다(다음 실행의 탐침이 채운다). 서버 계측을 끈 설정
 * (`contextWindow.serverProbe: false`)이면 런타임 입구처럼 서버 값을 쓰지 않는다. openai-compat 만 계측 대상이다.
 * 학습 창 조회의 모델은 런타임과 같은 규칙(`effectiveModel ?? profile.model`)이다.
 *
 * 로그 계약: 계측 없음 — 두 파일을 읽기만 한다. 읽기 실패(없음 · 손상 · 권한)와 키 조회 실패는 "모름"(`undefined`)이고 던지지 않는다.
 * 키 원문은 어디에도 남기지 않는다(캐시 키의 지문 계산에만 쓴다).
 */
export interface KnownWindowBounds {
  /** 넘침에서 학습한 창(`ContextWindowRegistry`). */
  learnedMaxTokens?: number;
  /** 서버가 알린 창(서버 계측 캐시). */
  serverWindowTokens?: number;
}

export interface KnownWindowBoundsInput {
  workspaceRoot: string | undefined;
  profile: ServerProfile;
  effectiveModel?: string;
  settings: ContextWindowSettings;
  /** 캐시 키의 인증 지문용 — 런타임 입구와 같은 키(`defaultSecretRef`)를 읽는다. 없으면 `anon` 키다. */
  secrets?: ApiKeyStore;
}

export async function lookupKnownWindowBounds(input: KnownWindowBoundsInput): Promise<KnownWindowBounds> {
  const { workspaceRoot, profile, settings } = input;
  if (!workspaceRoot) return {};
  const bounds: KnownWindowBounds = {};
  try {
    const registry = new ContextWindowRegistry(workspaceRoot);
    await registry.load();
    const learned = registry.lookup({
      profileId: profile.id,
      engine: profile.engine,
      effectiveModel: input.effectiveModel?.trim() || profile.model,
      providerConfigDigest: providerConfigDigest(profile),
    });
    if (learned !== undefined) bounds.learnedMaxTokens = learned;
  } catch {
    // 학습 파일을 읽지 못하면 "모름" — 런타임 입구(`createRuntimeEnvironment`)와 같다.
  }
  if (settings.serverProbe !== false && profile.engine === "openai-compat" && profile.baseUrl.trim()) {
    const apiKey = await input.secrets?.getApiKey(defaultSecretRef(profile)).catch(() => undefined);
    const windowTokens = new ServerCapabilityStore(workspaceRoot).lookupProbe(serverCapabilityKey(profile, apiKey))?.windowTokens;
    if (windowTokens !== undefined) bounds.serverWindowTokens = windowTokens;
  }
  return bounds;
}
