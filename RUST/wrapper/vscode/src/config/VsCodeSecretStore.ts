import type * as vscode from "vscode";
import type { ApiKeyStore, AuthCredential } from "./SecretStore.js";
import { defaultSecretRef, legacySecretRefFor } from "./SecretStore.js";
import type { ServerProfile } from "./schema.js";

export class VsCodeSecretStore implements ApiKeyStore {
  /**
   * @param currentProfiles 지금 설정의 프로필(작업공간 가드를 지난 값). 업그레이드 폴백이 그 참조를 쓰는 프로필의 수신자를 볼 때만
   *   부른다. 주지 않으면 폴백하지 않는다.
   */
  constructor(
    private readonly secrets: vscode.SecretStorage,
    private readonly currentProfiles?: () => readonly ServerProfile[],
  ) {}

  /**
   * 새 참조에 값이 없으면 1.7.3 이전 기본 참조를 한 번 더 본다(`legacySecretRefFor`, 2026-10-28 갭 보고서 #13) — 프로필을 저장하지
   * 않고 키만 넣어 둔 사용자가 업그레이드 뒤 키를 잃지 않게. 그 참조를 쓰는 프로필이 모두 프리셋과 같은 엔진 · 주소일 때만(리뷰 L1).
   * 옮겨 쓰지 않는다(읽기만).
   */
  async getApiKey(ref: string): Promise<string | undefined> {
    const value = await this.secrets.get(ref);
    if (value || !this.currentProfiles) return value;
    const legacy = legacySecretRefFor(ref, this.currentProfiles());
    return legacy ? (await this.secrets.get(legacy)) ?? value : value;
  }

  async setApiKey(ref: string, value: string): Promise<void> {
    await this.secrets.store(ref, value);
  }

  async deleteApiKey(ref: string): Promise<void> {
    await this.secrets.delete(ref);
  }

  async getAuthCredential(profile: ServerProfile): Promise<AuthCredential | undefined> {
    const value = await this.getApiKey(defaultSecretRef(profile));
    return value ? { type: "api-key", value } : undefined;
  }
}
