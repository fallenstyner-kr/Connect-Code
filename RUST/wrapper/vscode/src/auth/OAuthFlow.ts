import { readBodyText } from "../providers/ProviderFetch.js";
import { safeDiagnosticWrite } from "../engine/runtime/StreamWriteDeadline.js";
import type { OAuthTokenSet, OAuthTokenStore } from "./TokenStore.js";

export interface OAuthPkceSession {
  verifier: string;
  challenge: string;
  state: string;
  authorizationUrl: string;
}

export interface OAuthFlowOptions {
  authorizationEndpoint: string;
  tokenEndpoint: string;
  clientId: string;
  redirectUri: string;
  scope?: string;
  fetcher?: typeof fetch;
  timeoutMs?: number;
  signal?: AbortSignal;
}

const DEFAULT_TIMEOUT_MS = 30000;

export class OAuthFlow {
  private readonly fetcher: typeof fetch;

  constructor(private readonly options: OAuthFlowOptions, private readonly store?: OAuthTokenStore) {
    this.fetcher = options.fetcher ?? fetch;
  }

  async start(state = randomUrlSafe(24)): Promise<OAuthPkceSession> {
    const verifier = randomUrlSafe(64);
    const challenge = await pkceChallenge(verifier);
    const url = new URL(this.options.authorizationEndpoint);
    url.searchParams.set("response_type", "code");
    url.searchParams.set("client_id", this.options.clientId);
    url.searchParams.set("redirect_uri", this.options.redirectUri);
    url.searchParams.set("code_challenge", challenge);
    url.searchParams.set("code_challenge_method", "S256");
    url.searchParams.set("state", state);
    if (this.options.scope) url.searchParams.set("scope", this.options.scope);
    return { verifier, challenge, state, authorizationUrl: url.toString() };
  }

  async exchangeCode(code: string, verifier: string): Promise<OAuthTokenSet> {
    const tokens = await this.tokenRequest({
      grant_type: "authorization_code",
      code,
      client_id: this.options.clientId,
      redirect_uri: this.options.redirectUri,
      code_verifier: verifier,
    });
    await this.store?.save(tokens);
    return tokens;
  }

  async refresh(refreshToken: string): Promise<OAuthTokenSet> {
    const tokens = await this.tokenRequest({
      grant_type: "refresh_token",
      refresh_token: refreshToken,
      client_id: this.options.clientId,
    });
    await this.store?.save(tokens);
    return tokens;
  }

  private async tokenRequest(params: Record<string, string>): Promise<OAuthTokenSet> {
    const body = new URLSearchParams(params);
    const timeoutMs = Math.max(1, this.options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    const upstream = this.options.signal;
    const onAbort = () => controller.abort();
    if (upstream?.aborted) controller.abort();
    else upstream?.addEventListener("abort", onAbort, { once: true });
    let response: Response;
    try {
      response = await this.fetcher(this.options.tokenEndpoint, {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
        body: body.toString(),
        signal: controller.signal,
      });
    } catch (error) {
      if (controller.signal.aborted) throw new Error(`OAuth token request aborted or timed out after ${timeoutMs}ms`);
      throw error;
    } finally {
      clearTimeout(timer);
      upstream?.removeEventListener("abort", onAbort);
    }
    const text = await readBodyText(response, timeoutMs, upstream);
    if (!response.ok) {
      if (process.env.CONNECT_CODE_DEBUG === "1") {
        safeDiagnosticWrite(process.stderr, `OAuth token request failed (${response.status}): ${redactOAuthErrorBody(text).slice(0, 500)}\n`);
      }
      throw new Error(`OAuth token request failed: HTTP ${response.status}`);
    }
    const parsed = JSON.parse(text) as { access_token?: string; refresh_token?: string; token_type?: string; expires_in?: number; scope?: string };
    if (!parsed.access_token) throw new Error("OAuth token response missing access_token");
    return {
      accessToken: parsed.access_token,
      refreshToken: parsed.refresh_token,
      tokenType: parsed.token_type,
      expiresAt: typeof parsed.expires_in === "number" ? new Date(Date.now() + parsed.expires_in * 1000).toISOString() : undefined,
      scope: parsed.scope,
    };
  }
}

function redactOAuthErrorBody(value: string): string {
  return value
    .replace(/("(?:access_token|refresh_token|code|code_verifier|state)"\s*:\s*")[^"]+/gi, "$1[redacted]")
    .replace(/\b(?:access_token|refresh_token|code|code_verifier|state)=([^&\s]+)/gi, (match) => `${match.split("=")[0]}=[redacted]`);
}

async function pkceChallenge(verifier: string): Promise<string> {
  const data = new TextEncoder().encode(verifier);
  const digest = await crypto.subtle.digest("SHA-256", data);
  return base64Url(new Uint8Array(digest));
}

function randomUrlSafe(bytes: number): string {
  const values = new Uint8Array(bytes);
  crypto.getRandomValues(values);
  return base64Url(values);
}

function base64Url(values: Uint8Array): string {
  let binary = "";
  for (const value of values) binary += String.fromCharCode(value);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}
