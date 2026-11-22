import type { ApiKeyStore } from "../../../config/SecretStore.js";
import type { ConnectSettings } from "../../../config/schema.js";
import { DuckDuckGoClient } from "../../../integrations/DuckDuckGoClient.js";
import { FirecrawlClient, resolveFirecrawlApiKey } from "../../../integrations/FirecrawlClient.js";
import { describeFetchFailure } from "../../net/FetchFailure.js";

export type WebSearchStatusCode = "disabled" | "duckduckgo_degraded" | "duckduckgo_configured" | "firecrawl_disabled" | "firecrawl_missing_key" | "firecrawl_configured";

export interface WebSearchToolResult {
  provider: ConnectSettings["integrations"]["webSearch"]["provider"];
  query: string;
  status: WebSearchStatusCode;
  degraded: boolean;
  maxResults: number;
  results: Array<{ title: string; url: string; snippet?: string }>;
  message: string;
}

export async function runWebSearch(settings: ConnectSettings, secrets: ApiKeyStore | undefined, query: string): Promise<{ ok: boolean; content: WebSearchToolResult }> {
  const provider = settings.integrations.webSearch.provider;
  // 상한은 설정 범위(1..99)와 같다 (2026-10-21, 최대 상한 한도). 로더와 CLI 는 값을 묶지 않으므로 이 줄이 실제 상한이다.
  // Firecrawl v1 `/search` 의 `limit` 은 1..100 이라 99 는 제공자가 거절하지 않는다. DuckDuckGo 는 받은 결과를 잘라 쓸 뿐이다.
  const maxResults = Math.max(1, Math.min(99, settings.integrations.webSearch.maxResults || 5));
  if (!settings.integrations.webSearch.enabled) {
    return {
      ok: false,
      content: {
        provider,
        query,
        status: "disabled",
        degraded: true,
        maxResults,
        results: [],
        message: "Web search is disabled. Set integrations.webSearch.enabled to use this tool.",
      },
    };
  }
  if (provider === "firecrawl") return firecrawlSearch(settings, secrets, query, maxResults);
  return duckduckgoSearch(query, maxResults);
}

async function duckduckgoSearch(query: string, maxResults: number): Promise<{ ok: boolean; content: WebSearchToolResult }> {
  try {
    const results = await new DuckDuckGoClient().search(query, maxResults);
    // The DuckDuckGo Instant Answer API frequently returns empty results for general queries
    // (it is designed for direct answers, not broad web search). Surface this as a degraded
    // state with ok:false so the model knows to treat the information as absent, not empty.
    if (results.length === 0) {
      return {
        ok: false,
        content: {
          provider: "duckduckgo",
          query,
          status: "duckduckgo_degraded",
          degraded: true,
          maxResults,
          results: [],
          message: "DuckDuckGo Instant Answer returned no results for this query. The Instant Answer API is optimised for direct-answer queries, not broad web search. Try a more specific query or switch to the Firecrawl provider.",
        },
      };
    }
    return {
      ok: true,
      content: {
        provider: "duckduckgo",
        query,
        status: "duckduckgo_configured",
        degraded: false,
        maxResults,
        results,
        message: `DuckDuckGo Instant Answer returned ${results.length} result(s).`,
      },
    };
  } catch (error) {
    return {
      ok: false,
      content: {
        provider: "duckduckgo",
        query,
        status: "duckduckgo_degraded",
        degraded: true,
        maxResults,
        results: [],
        // 48회차 QA swept: `fetch failed` 로만 끝나지 않게 원인 체인을 함께 남긴다.
        message: describeFetchFailure(error),
      },
    };
  }
}

async function firecrawlSearch(settings: ConnectSettings, secrets: ApiKeyStore | undefined, query: string, maxResults: number): Promise<{ ok: boolean; content: WebSearchToolResult }> {
  const provider = "firecrawl" as const;
  if (!settings.optional.firecrawl.enabled) {
    return {
      ok: false,
      content: {
        provider,
        query,
        status: "firecrawl_disabled",
        degraded: true,
        maxResults,
        results: [],
        message: "Firecrawl web search is selected, but optional.firecrawl.enabled is false.",
      },
    };
  }
  const apiKey = await resolveFirecrawlApiKey(settings, secrets);
  if (!apiKey.value) {
    return {
      ok: false,
      content: {
        provider,
        query,
        status: "firecrawl_missing_key",
        degraded: true,
        maxResults,
        results: [],
        message: `Firecrawl web search requires an API key. Configure secret ref "${apiKey.ref}".`,
      },
    };
  }
  try {
    const results = await new FirecrawlClient().search(query, apiKey.value, maxResults);
    return {
      ok: true,
      content: { provider, query, status: "firecrawl_configured", degraded: false, maxResults, results, message: `Firecrawl returned ${results.length} result(s).` },
    };
  } catch (error) {
    return {
      ok: false,
      content: {
        provider,
        query,
        status: "firecrawl_configured",
        degraded: true,
        maxResults,
        results: [],
        // 48회차 QA swept: `fetch failed` 로만 끝나지 않게 원인 체인을 함께 남긴다.
        message: describeFetchFailure(error),
      },
    };
  }
}
