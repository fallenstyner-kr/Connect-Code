import { readBodyWithTimeout, safeFetch } from "../engine/net/SafeFetch.js";

export const DEFAULT_DUCKDUCKGO_API_URL = "https://api.duckduckgo.com/";

export interface DuckDuckGoResult {
  title: string;
  url: string;
  snippet?: string;
}

interface RelatedTopic {
  Text?: string;
  FirstURL?: string;
  /** Disambiguate category header — has nested Topics but no FirstURL of its own. */
  Name?: string;
  Topics?: RelatedTopic[];
}

interface InstantAnswerResponse {
  Heading?: string;
  AbstractText?: string;
  AbstractURL?: string;
  RelatedTopics?: RelatedTopic[];
  Results?: RelatedTopic[];
}

export class DuckDuckGoClient {
  constructor(private readonly apiUrl = DEFAULT_DUCKDUCKGO_API_URL) {}

  async search(query: string, limit: number): Promise<DuckDuckGoResult[]> {
    const url = `${this.apiUrl}?q=${encodeURIComponent(query)}&format=json&no_html=1&skip_disambig=1&no_redirect=1`;
    const response = await safeFetch(url, { headers: { accept: "application/json" } });
    const text = await readBodyWithTimeout(response);
    if (!response.ok) throw new Error(`DuckDuckGo Instant Answer failed: ${response.status} ${text.slice(0, 500)}`);
    let parsed: InstantAnswerResponse;
    try {
      parsed = JSON.parse(text) as InstantAnswerResponse;
    } catch (error) {
      throw new Error(`DuckDuckGo response was not valid JSON: ${error instanceof Error ? error.message : String(error)}`);
    }
    return normalizeDuckDuckGoResults(parsed, limit);
  }
}

export function normalizeDuckDuckGoResults(value: InstantAnswerResponse, limit: number): DuckDuckGoResult[] {
  const results: DuckDuckGoResult[] = [];
  // The Abstract is the top-line summary from the source Wikipedia/Wikidata entry.
  if (value.AbstractURL && value.AbstractText) {
    results.push({
      title: value.Heading?.trim() || value.AbstractURL,
      url: value.AbstractURL,
      snippet: value.AbstractText.trim(),
    });
  }
  for (const topic of flattenTopics(value.RelatedTopics ?? [])) {
    if (!topic.FirstURL) continue;
    const title = topic.Text?.trim() || topic.FirstURL;
    results.push({ title, url: topic.FirstURL, snippet: topic.Text?.trim() });
  }
  for (const topic of flattenTopics(value.Results ?? [])) {
    if (!topic.FirstURL) continue;
    results.push({ title: topic.Text?.trim() || topic.FirstURL, url: topic.FirstURL, snippet: topic.Text?.trim() });
  }
  // Deduplicate by URL while preserving first-seen ordering.
  const seen = new Set<string>();
  const deduped: DuckDuckGoResult[] = [];
  for (const result of results) {
    if (seen.has(result.url)) continue;
    seen.add(result.url);
    deduped.push(result);
  }
  return deduped.slice(0, Math.max(0, limit));
}

function flattenTopics(topics: RelatedTopic[]): RelatedTopic[] {
  const flat: RelatedTopic[] = [];
  for (const topic of topics) {
    if (Array.isArray(topic.Topics) && topic.Topics.length > 0) {
      // Category header (disambiguate node): has nested Topics but no own FirstURL.
      // Recurse into children; skip the header node itself to avoid category-name snippets.
      flat.push(...flattenTopics(topic.Topics));
    } else if (topic.FirstURL) {
      // Leaf result with an actual URL — include it.
      flat.push(topic);
    }
    // Nodes without FirstURL and without nested Topics are empty/irrelevant; skip them.
  }
  return flat;
}
