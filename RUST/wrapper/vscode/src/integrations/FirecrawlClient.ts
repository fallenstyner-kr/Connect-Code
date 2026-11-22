import type { ApiKeyStore } from "../config/SecretStore.js";
import type { ConnectSettings } from "../config/schema.js";
import { readBodyWithTimeout, safeFetch } from "../engine/net/SafeFetch.js";

export const DEFAULT_FIRECRAWL_API_URL = "https://api.firecrawl.dev/v1/search";
export const DEFAULT_FIRECRAWL_KEY_REF = "CONNECT_CODE_FIRECRAWL_API_KEY";

export interface FirecrawlSearchResult {
  title: string;
  url: string;
  snippet?: string;
}

export class FirecrawlClient {
  constructor(private readonly apiUrl = DEFAULT_FIRECRAWL_API_URL) {}

  async search(query: string, apiKey: string, limit: number): Promise<FirecrawlSearchResult[]> {
    const response = await safeFetch(this.apiUrl, {
      method: "POST",
      headers: { authorization: `Bearer ${apiKey}`, "content-type": "application/json" },
      body: JSON.stringify({ query, limit }),
    });
    const text = await readBodyWithTimeout(response);
    if (!response.ok) throw new Error(`Firecrawl search failed: ${response.status} ${text.slice(0, 500)}`);
    return normalizeFirecrawlResults(JSON.parse(text), limit);
  }
}

export async function resolveFirecrawlApiKey(settings: ConnectSettings, secrets?: ApiKeyStore): Promise<{ ref: string; value?: string }> {
  const ref = settings.optional.firecrawl.apiKeyRef ?? DEFAULT_FIRECRAWL_KEY_REF;
  return { ref, value: await secrets?.getApiKey(ref) };
}

export function normalizeFirecrawlResults(value: unknown, limit = 5): FirecrawlSearchResult[] {
  const record = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  const raw = Array.isArray(record.data) ? record.data : Array.isArray(record.results) ? record.results : [];
  return raw
    .map((item) => normalizeResult(item))
    .filter((item): item is FirecrawlSearchResult => !!item)
    .slice(0, Math.max(0, limit));
}

function normalizeResult(value: unknown): FirecrawlSearchResult | undefined {
  if (!value || typeof value !== "object") return undefined;
  const item = value as Record<string, unknown>;
  const url = stringValue(item.url) ?? stringValue(item.link);
  if (!url) return undefined;
  return {
    title: stringValue(item.title) ?? url,
    url,
    snippet: stringValue(item.description) ?? stringValue(item.snippet) ?? stringValue(item.markdown),
  };
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}
