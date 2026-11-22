// Log contract: credential lookup never logs or persists values; preset binding is in-memory only.
import type { ServerProfile } from "./schema.js";
import { installationDefault } from "./InstallationDefaults.js";

export type AuthCredential = { type: "api-key"; value: string } | { type: "bearer"; value: string };

export interface ApiKeyStore {
  getApiKey(ref: string): Promise<string | undefined>;
  setApiKey(ref: string, value: string): Promise<void>;
  deleteApiKey(ref: string): Promise<void>;
  getAuthCredential?(profile: ServerProfile): Promise<AuthCredential | undefined>;
}

export function defaultSecretRef(profile: ServerProfile): string {
  return profile.apiKeyRef ?? (profile.engine === "anthropic" ? "connectCode.anthropicApiKey" : "connectCode.openaiCompatApiKey");
}

/**
 * 업그레이드 폴백 (2026-10-28 갭 보고서 #13 · R180-4): 1.7.3 설치 프리셋은 기본 프로필(`default-openai-compatible`)에 새
 * `apiKeyRef` 를 달았다. 프로필을 저장하지 않은 기존 사용자의 키는 그 전 이름(엔진별 기본 참조)에 있으므로, **새 참조에 값이
 * 없을 때만** 옛 참조를 한 번 더 본다. 새 참조에 값이 생기면(다시 입력) 그것이 이긴다. 옮겨 쓰지 않는다 — 저장소 쓰기는 사용자가
 * 지운 키를 되살리는 경로가 되기 쉽다.
 *
 * 수신자를 넓히지 않는다(리뷰 L1): 그 참조를 쓰는 프로필이 하나 이상 있고 **모두 프리셋과 같은 엔진 · 주소**일 때만 대응을 돌려준다.
 * 프리셋 참조를 그대로 둔 채 주소나 엔진을 바꾼 프로필에는 옛 키가 가지 않는다. 전역 키 `CONNECT_CODE_API_KEY` 는 여기서 다루지
 * 않는다(`EnvSecretStore` 의 수신자 규칙이 맡는다).
 */
export function legacySecretRefFor(ref: string, profiles: readonly ServerProfile[]): string | undefined {
  for (const preset of installationDefault<ServerProfile[]>("profiles") ?? []) {
    if (preset.apiKeyRef !== ref) continue;
    const legacy = defaultSecretRef({ ...preset, apiKeyRef: undefined });
    if (legacy === ref) continue;
    const sharing = profiles.filter((profile) => defaultSecretRef(profile) === ref);
    if (sharing.length > 0 && sharing.every((profile) => sameRecipient(profile, preset))) return legacy;
  }
  return undefined;
}

function sameRecipient(a: ServerProfile, b: ServerProfile): boolean {
  return a.engine === b.engine && a.baseUrl.replace(/\/+$/, "") === b.baseUrl.replace(/\/+$/, "");
}

/** 같은 참조의 거절 진단은 프로세스당 한 번 — 매 요청마다 찍으면 작업자 · 재시도 로그가 이 줄로 덮인다. */
const reportedRefusals = new Set<string>();

export class EnvSecretStore implements ApiKeyStore {
  private readonly memory = new Map<string, string>();
  /** 전역 키 `CONNECT_CODE_API_KEY` 를 받아도 되는 참조 — 그 참조를 쓰는 프로필이 모두 한 수신자일 때만. */
  private readonly globalKeyRefs = new Set<string>();
  /** 전역 키를 거절한 참조 → 그 참조를 쓰는 서로 다른 수신자 수(진단용). */
  private readonly refusedRefs = new Map<string, number>();
  /** 새 프리셋 참조 → 옛 기본 참조(`legacySecretRefFor`). */
  private readonly legacyRefs = new Map<string, string>();
  private readonly unbound: boolean;

  /**
   * Bind a host-provided key only to an unambiguous recipient.
   *
   * - 설치 프리셋 참조: 그 참조를 쓰는 프로필이 모두 프리셋과 같은 엔진 · 주소일 때.
   * - 옛 기본 참조(`connectCode.openaiCompatApiKey` · `connectCode.anthropicApiKey`, 2026-10-28 갭 보고서 S1): 종전에는 수신자와
   *   무관하게 전역 키를 받았다 — `apiKeyRef` 없는 같은 엔진 프로필이 여럿이면(로컬 + 원격) 한 서버에 준 키가 다른 서버로도
   *   갔다. 이제 그 참조를 쓰는 프로필이 **모두 한 수신자**(같은 엔진 · 주소)일 때만 받는다.
   *   - 그대로인 경우: `--server` · `--engine` 한 번 실행(프로필이 하나로 바뀐다). VS2022 도 연결 칸(엔진 · 주소)을 채워
   *     실행하면 이 경우다.
   *   - 받지 못하는 경우: `--config` 파일(VS2022 의 넘겨주기 설정 파일 포함)에 `apiKeyRef` 없는 같은 엔진 프로필이 둘 이상이고
   *     주소가 다를 때. 그때 stderr 에 한 번 알린다(참조 이름 · 수신자 수 · 할 일, 값은 내지 않는다) — 프로필마다 `apiKeyRef` 를 단다.
   *   - 하위 작업자는 이 판정을 다시 하지 않는다: 부모가 판정을 마친 키만 `env[ref]` 로 받고 전역 키는 물려받지 않는다
   *     (`SubagentRunner.workerInheritedEnv`, 리뷰 M1).
   * - 인자 없이 만든 저장소(`new EnvSecretStore()`, 시험 · 내부 도구)는 수신자를 모르므로 옛 기본 참조에 종전 동작을 유지한다.
   *   프로필 목록을 넘겼는데 비어 있으면(`[]`) 수신자가 0 이므로 거절한다(리뷰 L2). 제품 경로(CliHarness · main)는 언제나
   *   설정의 프로필 목록을 넘긴다.
   */
  constructor(profiles?: readonly ServerProfile[]) {
    this.unbound = profiles === undefined;
    const bound = profiles ?? [];
    const recipients = (sharing: readonly ServerProfile[]): number =>
      new Set(sharing.map((profile) => `${profile.engine} ${profile.baseUrl.replace(/\/+$/, "")}`)).size;
    const presets = installationDefault<ServerProfile[]>("profiles") ?? [];
    for (const preset of presets) {
      const ref = defaultSecretRef(preset);
      const sharingRef = bound.filter((profile) => defaultSecretRef(profile) === ref);
      if (sharingRef.length === 0) continue;
      if (sharingRef.every((profile) => sameRecipient(profile, preset))) this.globalKeyRefs.add(ref);
      else this.refusedRefs.set(ref, recipients(sharingRef));
      const legacy = legacySecretRefFor(ref, bound);
      if (legacy) this.legacyRefs.set(ref, legacy);
    }
    for (const ref of LEGACY_DEFAULT_REFS) {
      const sharingRef = bound.filter((profile) => defaultSecretRef(profile) === ref);
      if (sharingRef.length === 0) continue;
      if (sharingRef.every((profile) => sameRecipient(profile, sharingRef[0]!))) this.globalKeyRefs.add(ref);
      else this.refusedRefs.set(ref, recipients(sharingRef));
    }
  }

  async getApiKey(ref: string): Promise<string | undefined> {
    const legacy = this.legacyRefs.get(ref);
    const own = this.memory.get(ref) ?? process.env[ref] ?? (legacy ? this.memory.get(legacy) ?? process.env[legacy] : undefined);
    if (own !== undefined) return own;
    const global = process.env.CONNECT_CODE_API_KEY;
    if (this.globalKeyRefs.has(ref) || (this.unbound && LEGACY_DEFAULT_REFS.includes(ref))) return global;
    if (global && this.refusedRefs.has(ref) && !reportedRefusals.has(ref)) {
      reportedRefusals.add(ref);
      process.stderr.write(
        `Connect Code: CONNECT_CODE_API_KEY 를 "${ref}" 에 쓰지 않았습니다 — 전역 키는 받을 서버가 하나로 정해진 참조에만 씁니다 `
        + `(이 참조를 쓰는 연결 대상: ${this.refusedRefs.get(ref)}곳). 프로필마다 apiKeyRef 를 다세요.\n`,
      );
    }
    return undefined;
  }

  async setApiKey(ref: string, value: string): Promise<void> {
    this.memory.set(ref, value);
  }

  async deleteApiKey(ref: string): Promise<void> {
    this.memory.delete(ref);
  }

  async getAuthCredential(profile: ServerProfile): Promise<AuthCredential | undefined> {
    const token = profile.engine === "anthropic" ? process.env.CONNECT_CODE_ANTHROPIC_BEARER : undefined;
    if (token) return { type: "bearer", value: token };
    const apiKey = await this.getApiKey(defaultSecretRef(profile));
    return apiKey ? { type: "api-key", value: apiKey } : undefined;
  }
}

const LEGACY_DEFAULT_REFS: readonly string[] = ["connectCode.openaiCompatApiKey", "connectCode.anthropicApiKey"];
