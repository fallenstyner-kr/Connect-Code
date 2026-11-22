import { providerFetch, readBodyJson, providerErrorMessage } from "../../providers/ProviderFetch.js";

/**
 * Second Brain knowledge-aligned vectorization (Plan 13 extension).
 *
 * Captured notes are embedded into a fixed vector space so related knowledge clusters together and
 * can be retrieved by meaning (cosine similarity), not just lexical token overlap. Two modes:
 *
 *  - "local"  — deterministic, offline, no dependency: feature-hashing (the "hashing trick") over
 *    latin word tokens and CJK character bigrams, sublinear TF weighting, L2-normalized. Always
 *    available; the default. Same input → same vector, so query and document vectors share a space.
 *  - "remote" — calls an OpenAI-compatible `/v1/embeddings` endpoint for true neural embeddings.
 *    Opt-in; degrades to local when the endpoint/key is missing.
 *
 * Every vector records the embedder's `model` label so search never mixes incompatible spaces
 * (a remote query vector is only compared against remote vectors of the same model, and vice versa).
 */
export interface BrainEmbedder {
  /** Stable label identifying the embedding space (e.g. "local-hash-v1-d256", "remote:text-embedding-3-small"). */
  readonly model: string;
  /** Embed one text into a unit-length vector. Never throws for local; remote callers should guard. */
  embed(text: string): Promise<number[]>;
}

const DEFAULT_DIM = 256;

// Word characters mirror OkfVaultStore's tokenizer: latin + digits, Hangul, kana, CJK ideographs.
const WORD_CHARS = "a-z0-9\\u3131-\\u318e\\uac00-\\ud7a3\\u3040-\\u30ff\\u4e00-\\u9fff";
const NON_WORD_RE = new RegExp(`[^${WORD_CHARS}]+`, "g");
const CJK_RE = /[ㄱ-ㆎ가-힣぀-ヿ一-鿿]/;

/** FNV-1a 32-bit hash — deterministic, fast, dependency-free. */
function fnv1a(text: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    hash ^= text.charCodeAt(i);
    // 32-bit FNV prime multiply via shifts (avoids BigInt / float precision loss).
    hash = (hash + ((hash << 1) + (hash << 4) + (hash << 7) + (hash << 8) + (hash << 24))) >>> 0;
  }
  return hash >>> 0;
}

/**
 * Tokenize for embedding. To align morphological variants ("invalidate" ~ "invalidation") and short
 * queries, latin/number words emit the whole word plus boundary-padded character trigrams (subword
 * features). CJK words emit character bigrams, which align Korean/Chinese far better than single
 * ideographs. Subword overlap is what makes related-but-not-identical text cluster in the space.
 */
function embedTokens(text: string): string[] {
  const tokens: string[] = [];
  for (const raw of text.toLowerCase().split(NON_WORD_RE)) {
    if (!raw) continue;
    if (CJK_RE.test(raw)) {
      if (raw.length === 1) tokens.push(`cjk:${raw}`);
      for (let i = 0; i + 1 < raw.length; i++) tokens.push(`cjk:${raw.slice(i, i + 2)}`);
    } else if (raw.length >= 2) {
      tokens.push(`w:${raw}`);
      const padded = `^${raw}$`;
      for (let i = 0; i + 3 <= padded.length; i++) tokens.push(`g:${padded.slice(i, i + 3)}`);
    }
  }
  return tokens;
}

/**
 * Build a deterministic, L2-normalized feature-hashed vector for `text`. Unsigned hashing (weights
 * are always positive) is used deliberately: a shared token can never be canceled by an accidental
 * opposite-sign collision, so cosine similarity stays monotonic in shared-feature weight — robust
 * for retrieval even when two texts overlap on only one token.
 */
export function localEmbed(text: string, dim = DEFAULT_DIM): number[] {
  const vector = new Array<number>(dim).fill(0);
  const counts = new Map<string, number>();
  for (const token of embedTokens(text)) counts.set(token, (counts.get(token) ?? 0) + 1);
  for (const [token, tf] of counts) {
    const index = fnv1a(token) % dim;
    // Sublinear TF dampens the effect of a token repeated many times.
    vector[index] += 1 + Math.log(tf);
  }
  let norm = 0;
  for (const v of vector) norm += v * v;
  norm = Math.sqrt(norm);
  if (norm === 0) return vector;
  for (let i = 0; i < dim; i++) vector[i] /= norm;
  return vector;
}

/** Cosine similarity of two equal-length vectors. Inputs are unit-length, so this is a dot product. */
export function cosineSimilarity(a: number[], b: number[]): number {
  if (a.length !== b.length) return 0;
  let dot = 0;
  for (let i = 0; i < a.length; i++) dot += a[i] * b[i];
  return dot;
}

class LocalBrainEmbedder implements BrainEmbedder {
  readonly model: string;
  constructor(private readonly dim: number) {
    this.model = `local-hash-v2-d${dim}`;
  }
  async embed(text: string): Promise<number[]> {
    return localEmbed(text, this.dim);
  }
}

class RemoteBrainEmbedder implements BrainEmbedder {
  readonly model: string;
  constructor(
    private readonly endpoint: string,
    private readonly modelName: string,
    private readonly apiKey: string | undefined,
    private readonly timeoutMs: number,
  ) {
    this.model = `remote:${modelName}`;
  }
  async embed(text: string): Promise<number[]> {
    const headers: Record<string, string> = { "content-type": "application/json" };
    if (this.apiKey) headers.authorization = `Bearer ${this.apiKey}`;
    const url = this.endpoint.replace(/\/+$/, "").endsWith("/embeddings") ? this.endpoint : `${this.endpoint.replace(/\/+$/, "")}/embeddings`;
    const response = await providerFetch(
      url,
      { method: "POST", headers, body: JSON.stringify({ model: this.modelName, input: text }) },
      { timeoutMs: this.timeoutMs },
    );
    if (!response.ok) throw new Error(await providerErrorMessage("Embeddings", response, this.timeoutMs));
    const body = await readBodyJson<{ data?: Array<{ embedding?: number[] }> }>(response, this.timeoutMs);
    const vector = body.data?.[0]?.embedding;
    if (!Array.isArray(vector) || vector.length === 0) throw new Error("Embeddings response had no vector.");
    // Normalize to unit length so cosineSimilarity stays a dot product regardless of provider scaling.
    let norm = 0;
    for (const v of vector) norm += v * v;
    norm = Math.sqrt(norm) || 1;
    return vector.map((v) => v / norm);
  }
}

export interface BrainEmbeddingConfig {
  enabled: boolean;
  mode: "local" | "remote";
  dim: number;
  model?: string;
  endpoint?: string;
}

/**
 * Build the embedder from settings. Remote requires both an endpoint and a model; without them (or
 * without a resolved key for an auth-required endpoint) it degrades to local so capture never breaks.
 */
export function createBrainEmbedder(config: BrainEmbeddingConfig | undefined, apiKey?: string, timeoutMs = 30000): BrainEmbedder {
  const dim = config?.dim && config.dim > 0 ? config.dim : DEFAULT_DIM;
  if (config?.mode === "remote" && config.endpoint && config.model) {
    return new RemoteBrainEmbedder(config.endpoint, config.model, apiKey, timeoutMs);
  }
  return new LocalBrainEmbedder(dim);
}
