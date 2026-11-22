import { activeProfile, type ConnectSettings, type ServerProfile } from "../config/schema.js";
import { defaultSecretRef, type ApiKeyStore } from "../config/SecretStore.js";
import { resolveAnthropicAuthCredential } from "../auth/OAuthStatus.js";
import { AnthropicProvider } from "./AnthropicProvider.js";
import { OpenAICompatProvider } from "./OpenAICompatProvider.js";
import { SmartRoutingProvider, type SmartRoutingCandidate, type SmartRoutingOptions } from "./SmartRoutingProvider.js";
import { CoordinatedProvider, ShadowCoordinatedProvider, isLocalProviderEndpoint, providerCapacityKey } from "./ProviderRequestCoordinator.js";
import { providerConfigDigest } from "../engine/runtime/ContextWindowRegistry.js";
import { serverCapabilityKey, type ServerCapabilityStore } from "./ServerCapabilityProbe.js";
import type { ILLMProvider } from "./types.js";

/**
 * Plan 119 (F-02): grace window added on top of the runtime's owner deadline so the provider's own
 * backstop timer never races the runtime's stall-watch abort at the same instant (see
 * ConversationRuntime's first-token/idle abort timers). Kept as an internal constant rather than a
 * new setting until real operational need for tuning it arises.
 */
export const PROVIDER_BACKSTOP_GRACE_MS = 5000;

/**
 * 시험 하네스가 설치한 provider 생성기 (종합 QA 2026-10-17, 보안 LOW).
 *
 * 종전에는 환경 변수 하나(시험용 provider 선택 변수 = "steering")가 데스크톱 · VSIX · CLI 어디서든 실제 provider 를
 * 시험용으로 바꾸고 대화를 로그 파일에 남겼다. 환경은 프로세스 밖에서 오는 입력이라 제품이 그것만 보고 provider 를
 * 바꾸면 안 된다. 이제 시험용 provider 는 시험 트리의 CLI 하네스(`steering-cli.ts`)에만 있고, 그 하네스가 이 함수로
 * 설치한다 — 제품 진입점은 이 함수를 부르지 않는다(`qa1017-test-provider-gate.test.ts` 가 제품 소스에 그 변수 이름 ·
 * 하네스 경로가 없음을 지킨다).
 */
let testProviderOverride: (() => ILLMProvider) | undefined;

/** 시험 하네스 전용. `undefined` 를 넘기면 원래대로 돌아온다. */
export function installTestProviderForHarness(create: (() => ILLMProvider) | undefined): void {
  testProviderOverride = create;
}

/**
 * 실행 환경이 provider 에 넘기는 것 (Plan 167 F-06). 없으면(목록 조회 · doctor 같은 일회성 호출) 종전과 같다 —
 * `stream_options` 거절은 그 provider 인스턴스 안에서만 기억한다.
 */
export interface ProviderBuildContext {
  /** 작업공간의 영속 계측 캐시. 있으면 `stream_options` 거절(F-06)과 `strict-reasoning-echo`(F-15)를 프로세스를 넘어 기억한다(CLI 턴 · VS2022 프롬프트). */
  serverCapabilityStore?: ServerCapabilityStore;
}

export class ProviderFactory {
  static async create(settings: ConnectSettings, secrets: ApiKeyStore, routingOptions?: SmartRoutingOptions, context?: ProviderBuildContext): Promise<ILLMProvider> {
    if (testProviderOverride) return testProviderOverride();
    if (settings.smartRouter.enabled) return ProviderFactory.createSmartRouter(settings, secrets, routingOptions, context);
    return ProviderFactory.createFromProfile(activeProfile(settings), settings, secrets, context);
  }

  static async createFromProfile(profile: ServerProfile, settings: ConnectSettings, secrets: ApiKeyStore, context?: ProviderBuildContext): Promise<ILLMProvider> {
    return ProviderFactory.createDirectFromProfile(profile, settings, secrets, context);
  }

  private static async createSmartRouter(settings: ConnectSettings, secrets: ApiKeyStore, routingOptions?: SmartRoutingOptions, context?: ProviderBuildContext): Promise<ILLMProvider> {
    const active = activeProfile(settings);
    const candidateIds = settings.smartRouter.candidateProfileIds.length > 0 ? settings.smartRouter.candidateProfileIds : [settings.activeProfileId];
    const profiles = candidateIds.map((id) => settings.profiles.find((profile) => profile.id === id)).filter((profile): profile is ServerProfile => !!profile);
    const candidates: SmartRoutingCandidate[] = (profiles.length > 0 ? profiles : [active]).map((profile) => ({
      profileId: profile.id,
      label: profile.label,
      create: () => ProviderFactory.createDirectFromProfile(profile, settings, secrets, context),
      // Plan 121 §3.4: stable per-candidate identity so a prepareForCandidate recipient can key the
      // §3.5 adaptive window registry by the same digest.
      descriptor: {
        profileId: profile.id,
        engine: profile.engine,
        effectiveModel: profile.model,
        providerConfigDigest: providerConfigDigest(profile),
      },
    }));
    return new SmartRoutingProvider(candidates, routingOptions);
  }

  private static async createDirectFromProfile(profile: ServerProfile, settings: ConnectSettings, secrets: ApiKeyStore, context?: ProviderBuildContext): Promise<ILLMProvider> {
    const idleTimeoutMs = ProviderFactory.resolveProviderIdleTimeout(settings);
    const base = await ProviderFactory.buildDirectProvider(profile, settings, secrets, idleTimeoutMs, context);
    // Plan 122 §5.4: every direct provider — the main runtime's, the compactor's, and each Smart Router
    // candidate's (all routed through here, §6.3 gate 4 single acquisition point) — is wrapped so the
    // shared coordinator measures per-endpoint client concurrency. By default this is SHADOW only (never
    // serializes, behavior unchanged). When the §6.4 opt-in canary is enabled AND the endpoint is local,
    // it becomes the ENFORCING lane instead: one in-flight stream per local endpoint (RC-15: the
    // compactor's summarizer shares this same lane because it is built here too).
    const engine = profile.engine;
    const endpoint = engine === "anthropic" ? profile.baseUrl || "https://api.anthropic.com" : profile.baseUrl;
    const capacityKey = providerCapacityKey(engine, endpoint);
    if (settings.runtime.providerLaneLocalSerialization === true && isLocalProviderEndpoint(endpoint)) {
      return new CoordinatedProvider(base, capacityKey, 1, undefined, 250, settings.requestTimeoutMs);
    }
    return new ShadowCoordinatedProvider(base, capacityKey);
  }

  private static async buildDirectProvider(profile: ServerProfile, settings: ConnectSettings, secrets: ApiKeyStore, idleTimeoutMs: number | undefined, context?: ProviderBuildContext): Promise<ILLMProvider> {
    switch (profile.engine) {
      case "openai-compat": {
        const apiKey = await secrets.getApiKey(defaultSecretRef(profile));
        const store = context?.serverCapabilityStore;
        // 계측 캐시와 같은 키(설정 지문 + 인증 지문) — 키 원문은 남지 않는다.
        const capabilityKey = store ? serverCapabilityKey(profile, apiKey) : undefined;
        return new OpenAICompatProvider({
          id: "openai-compat",
          baseUrl: profile.baseUrl,
          apiKey,
          defaultModel: profile.model || undefined,
          timeoutMs: settings.requestTimeoutMs,
          idleTimeoutMs,
          thinking: profile.thinking,
          // Plan 167 F-09: 설정이 provider 까지 실제로 닿는 자리 — 없으면(옛 설정 객체) 기본 auto 와 같게 켠다.
          splitInlineThink: settings.generation.splitInlineThink !== "off",
          ...(store && capabilityKey ? {
            streamOptionsMemory: {
              rejected: () => store.streamOptionsRejected(capabilityKey),
              recordRejected: () => store.recordStreamOptionsRejected(capabilityKey),
            },
            // Plan 167 F-15: (origin, 모델) 단위 — 요청이 고른 모델로 설정 지문을 다시 만든다(프로필 모델이면 위 키와 같다).
            reasoningEchoMemory: {
              required: (model: string) => store.reasoningEchoRequired(serverCapabilityKey({ ...profile, model }, apiKey)),
              recordRequired: (model: string) => store.recordReasoningEchoRequired(serverCapabilityKey({ ...profile, model }, apiKey)),
            },
          } : {}),
        });
      }
      case "anthropic":
        return new AnthropicProvider({
          id: "anthropic",
          baseUrl: profile.baseUrl || "https://api.anthropic.com",
          credential: await resolveAnthropicAuthCredential(settings, profile, secrets),
          defaultModel: profile.model,
          timeoutMs: settings.requestTimeoutMs,
          idleTimeoutMs,
          promptCache: settings.anthropic.promptCache,
          promptCacheTtl: settings.anthropic.promptCacheTtl,
        });
      default:
        throw new Error(`Unsupported provider engine: ${(profile as { engine: string }).engine}`);
    }
  }

  /**
   * Plan 117 F-03: the runtime (ConversationRuntime) is the deadline OWNER — its stall watch aborts a
   * silent stream at a separate, longer first-token window (default 300s) before the first provider
   * event, then at the tighter mid-stream idle window afterward. The provider's OWN idle timer must
   * therefore be a looser BACKSTOP that never fires before the runtime intends to. Previously
   * `streamIdleTimeoutMs || undefined` made the provider fall back to `requestTimeoutMs` (120s), which
   * preempted the runtime's 300s first-token window on a local model whose prompt-eval emits no events
   * — the provider aborted at 120s and the first-token window was never honoured. Return an idle
   * timeout that is at least the configured first-token window so the provider can only ever fire
   * after the runtime's owner deadline.
   * Plan 119 (F-02): add {@link PROVIDER_BACKSTOP_GRACE_MS} on top of that value so the provider's
   * timer cannot race the runtime's own abort at the exact same millisecond — it must always fire
   * strictly after.
   */
  static resolveProviderIdleTimeout(settings: ConnectSettings): number | undefined {
    const streamIdle = settings.runtime.streamIdleTimeoutMs ?? 0; // 0 → "no explicit override; provider uses requestTimeoutMs"
    const firstToken = settings.runtime.firstTokenTimeoutMs ?? 0;
    if (firstToken > 0) {
      const effectiveStreamIdle = streamIdle > 0 ? streamIdle : settings.requestTimeoutMs;
      return Math.max(effectiveStreamIdle, firstToken) + PROVIDER_BACKSTOP_GRACE_MS;
    }
    return streamIdle > 0 ? streamIdle + PROVIDER_BACKSTOP_GRACE_MS : undefined;
  }
}
