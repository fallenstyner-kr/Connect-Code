import { mkdir, readFile, unlink } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import type { ApiKeyStore } from "../config/SecretStore.js";
import { writeJsonAtomic } from "../engine/runtime/AtomicFile.js";

export interface OAuthTokenSet {
  accessToken: string;
  refreshToken?: string;
  tokenType?: string;
  expiresAt?: string;
  scope?: string;
}

export interface OAuthTokenStore {
  load(): Promise<OAuthTokenSet | undefined>;
  save(tokens: OAuthTokenSet): Promise<void>;
  clear(): Promise<void>;
}

export class SecretOAuthTokenStore implements OAuthTokenStore {
  constructor(
    private readonly secrets: ApiKeyStore,
    private readonly accessTokenRef: string,
    private readonly refreshTokenRef: string,
    private readonly metadata?: { expiresAt?: string; scope?: string; tokenType?: string },
  ) {}

  async load(): Promise<OAuthTokenSet | undefined> {
    const accessToken = await this.secrets.getApiKey(this.accessTokenRef);
    if (!accessToken) return undefined;
    const refreshToken = await this.secrets.getApiKey(this.refreshTokenRef);
    return { accessToken, refreshToken, ...this.metadata };
  }

  async save(tokens: OAuthTokenSet): Promise<void> {
    await this.secrets.setApiKey(this.accessTokenRef, tokens.accessToken);
    if (tokens.refreshToken) await this.secrets.setApiKey(this.refreshTokenRef, tokens.refreshToken);
  }

  async clear(): Promise<void> {
    await this.secrets.deleteApiKey(this.accessTokenRef);
    await this.secrets.deleteApiKey(this.refreshTokenRef);
  }
}

export class FileOAuthTokenStore implements OAuthTokenStore {
  constructor(private readonly filePath: string) {}

  async load(): Promise<OAuthTokenSet | undefined> {
    if (!existsSync(this.filePath)) return undefined;
    const parsed = JSON.parse(await readFile(this.filePath, "utf8")) as Partial<OAuthTokenSet>;
    return typeof parsed.accessToken === "string" && parsed.accessToken.length > 0 ? (parsed as OAuthTokenSet) : undefined;
  }

  async save(tokens: OAuthTokenSet): Promise<void> {
    await mkdir(path.dirname(this.filePath), { recursive: true });
    // Restrict to owner-only read/write — OAuth tokens are sensitive and the default umask
    // (typically 022) would otherwise leave them readable by other users on the same host.
    await writeJsonAtomic(this.filePath, tokens, { mode: 0o600 });
  }

  async clear(): Promise<void> {
    await unlink(this.filePath).catch(() => undefined);
  }
}
