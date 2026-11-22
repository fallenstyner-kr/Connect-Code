import { defaultSecretRef, type ApiKeyStore, type AuthCredential } from "../config/SecretStore.js";
import type { ConnectSettings, ServerProfile } from "../config/schema.js";

export const DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF = "CONNECT_CODE_ANTHROPIC_BEARER";
export const DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF = "CONNECT_CODE_ANTHROPIC_REFRESH_TOKEN";

export type OAuthStatusState =
  | "disabled"
  | "invalid_profile"
  | "unsupported_profile"
  | "missing_access_token"
  | "missing_refresh_token"
  | "refresh_required"
  | "refresh_failed"
  | "configured";

export interface OAuthStatusResult {
  enabled: boolean;
  state: OAuthStatusState;
  profileId?: string;
  accessTokenRef?: string;
  refreshTokenRef?: string;
  expiresAt?: string;
  message: string;
}

export function oauthConfigStatus(settings: ConnectSettings): OAuthStatusResult {
  return buildOAuthConfigStatus(settings);
}

export async function oauthStatus(settings: ConnectSettings, secrets?: ApiKeyStore): Promise<OAuthStatusResult> {
  const status = buildOAuthConfigStatus(settings);
  if (status.state !== "configured" || !secrets) return status;
  return statusWithSecrets(
    settings,
    secrets,
    status.profileId ?? settings.activeProfileId,
    status.accessTokenRef ?? DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF,
    status.refreshTokenRef ?? DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF
  );
}

export function oauthStatusText(status: OAuthStatusResult): string {
  return `oauth: ${status.state} - ${status.message}`;
}

export async function resolveAnthropicAuthCredential(settings: ConnectSettings, profile: ServerProfile, secrets: ApiKeyStore): Promise<AuthCredential | undefined> {
  if (settings.optional.oauth.enabled && isOAuthTargetProfile(settings, profile) && profile.engine === "anthropic") {
    const status = await oauthStatus(settings, secrets);
    if (status.state === "configured") {
      const accessToken = await secrets.getApiKey(status.accessTokenRef ?? DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF);
      if (accessToken) return { type: "bearer", value: accessToken };
    }
    // Token is expired and refresh is required — do NOT return the expired token.
    // Fall through so the caller can surface a proper auth error rather than a silent 401.
    if (status.state === "refresh_required") return undefined;
  }
  if (secrets.getAuthCredential) return secrets.getAuthCredential(profile);
  const apiKey = await secrets.getApiKey(defaultSecretRef(profile));
  return apiKey ? { type: "api-key", value: apiKey } : undefined;
}

function buildOAuthConfigStatus(settings: ConnectSettings): OAuthStatusResult {
  const config = settings.optional.oauth;
  const accessTokenRef = config.accessTokenRef ?? DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF;
  const refreshTokenRef = config.refreshTokenRef ?? DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF;
  const profileId = config.profileId ?? settings.activeProfileId;
  if (!config.enabled) {
    return {
      enabled: false,
      state: "disabled",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      message: "OAuth is disabled. API key authentication is active.",
    };
  }

  const profile = settings.profiles.find((item) => item.id === profileId);
  if (!profile) {
    return {
      enabled: true,
      state: "invalid_profile",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `OAuth profile ${profileId} is not configured.`,
    };
  }
  if (profile.engine !== "anthropic") {
    return {
      enabled: true,
      state: "unsupported_profile",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `OAuth currently supports Anthropic profiles only; profile ${profileId} uses ${profile.engine}.`,
    };
  }
  if (config.lastRefreshError) {
    return {
      enabled: true,
      state: "refresh_failed",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `Anthropic OAuth token refresh failed: ${redactSecretText(config.lastRefreshError)}. Re-authenticate or replace the refresh token secret.`,
    };
  }
  return {
    enabled: true,
    state: "configured",
    profileId,
    accessTokenRef,
    refreshTokenRef,
    expiresAt: config.expiresAt,
    message: `Anthropic OAuth is enabled for profile ${profileId}; token secrets are checked by /doctor or /oauth status.`,
  };
}

async function statusWithSecrets(settings: ConnectSettings, secrets: ApiKeyStore, profileId: string, accessTokenRef: string, refreshTokenRef: string): Promise<OAuthStatusResult> {
  const config = settings.optional.oauth;
  const accessToken = await secrets.getApiKey(accessTokenRef);
  if (!accessToken) {
    return {
      enabled: true,
      state: "missing_access_token",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `Anthropic OAuth is enabled but access token is missing from secret ref ${accessTokenRef}.`,
    };
  }
  if (!isExpired(config.expiresAt)) {
    return {
      enabled: true,
      state: "configured",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `Anthropic OAuth bearer token is configured for profile ${profileId}.`,
    };
  }
  const refreshToken = await secrets.getApiKey(refreshTokenRef);
  if (!refreshToken) {
    return {
      enabled: true,
      state: "missing_refresh_token",
      profileId,
      accessTokenRef,
      refreshTokenRef,
      expiresAt: config.expiresAt,
      message: `Anthropic OAuth access token is expired and refresh token is missing from secret ref ${refreshTokenRef}.`,
    };
  }
  return {
    enabled: true,
    state: "refresh_required",
    profileId,
    accessTokenRef,
    refreshTokenRef,
    expiresAt: config.expiresAt,
    message: `Anthropic OAuth access token is expired; refresh token ref ${refreshTokenRef} is configured for refresh.`,
  };
}

function isOAuthTargetProfile(settings: ConnectSettings, profile: ServerProfile): boolean {
  return (settings.optional.oauth.profileId ?? settings.activeProfileId) === profile.id;
}

function isExpired(expiresAt: string | undefined): boolean {
  if (!expiresAt) return false;
  const timestamp = Date.parse(expiresAt);
  return Number.isFinite(timestamp) && timestamp <= Date.now();
}

function redactSecretText(value: string): string {
  return value
    .replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [REDACTED]")
    .replace(/sk-[A-Za-z0-9_-]{8,}/g, "[REDACTED]")
    .replace(/[A-Za-z0-9_-]{24,}/g, "[REDACTED]");
}
