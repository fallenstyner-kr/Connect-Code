import type { BrainRetrievalSettings } from "../../config/schema.js";
import type { BrainNote, BrainSemanticHit, OkfVaultStore } from "./OkfVaultStore.js";

/**
 * Plan 90 — vectorless-first retrieval (OpenKB PageIndex-style baseline): score every concept/entity/
 * summary against the prompt using ONLY its index-level metadata (title/description/tags) — the same
 * fields `index.md` lists — before ever touching full note bodies. This is the "reason over a
 * lightweight index before full content" pattern PageIndex uses to avoid embeddings; the full body is
 * only read for the notes that actually match, for injection. No embeddings required.
 */

export interface VaultRetrievalHit {
  note: BrainNote;
  score: number;
  snippet: string;
}

// Word characters mirror OkfVaultStore's tokenizer: latin + digits, Hangul, kana, CJK ideographs.
const WORD_CHARS = "a-z0-9\\u3131-\\u318e\\uac00-\\ud7a3\\u3040-\\u30ff\\u4e00-\\u9fff";
const NON_WORD_RE = new RegExp(`[^${WORD_CHARS}]+`, "g");

function tokenizePrompt(prompt: string): string[] {
  return [...new Set(prompt.toLowerCase().split(NON_WORD_RE).filter((t) => t.length >= 2))].slice(0, 20);
}

/** Word-boundary match for ASCII tokens (so "no" doesn't hit inside "Notes"), substring match for CJK
 * tokens (Korean is agglutinative, so a bare substring match is the useful behavior there). Mirrors
 * OkfVaultStore's own `scanToken` — a naive `.includes()` here previously scored "no" as a hit inside
 * "Redis Caching Notes", injecting unrelated notes for short common-word queries. */
function tokenMatches(haystack: string, token: string): boolean {
  if (/^[a-z0-9]+$/.test(token)) return new RegExp(`\\b${token}\\b`).test(haystack);
  return haystack.includes(token);
}

function scoreAgainstIndex(tokens: string[], note: BrainNote): number {
  const titleLower = note.title.toLowerCase();
  const descLower = (note.description ?? "").toLowerCase();
  const tagsLower = note.tags.join(" ").toLowerCase();
  let score = 0;
  for (const token of tokens) {
    if (tokenMatches(titleLower, token)) score += 3;
    if (tokenMatches(descLower, token)) score += 2;
    if (tokenMatches(tagsLower, token)) score += 1;
  }
  return score;
}

/**
 * Score every concept/entity/summary against the prompt using index-level metadata only, then return
 * the top matches with a body snippet for injection. Mirrors the metadata `index.md` publishes, so
 * results are exactly the candidate set a human browsing `index.md` would consider first.
 */
export async function indexGuidedSearch(store: OkfVaultStore, prompt: string, limit: number): Promise<VaultRetrievalHit[]> {
  const tokens = tokenizePrompt(prompt);
  if (tokens.length === 0) return [];
  const notes = await store.list();
  return notes
    .map((note) => ({ note, score: scoreAgainstIndex(tokens, note) }))
    .filter((hit) => hit.score > 0)
    .sort((a, b) => b.score - a.score)
    .slice(0, limit)
    .map((hit) => ({ note: hit.note, score: hit.score, snippet: hit.note.body.slice(0, 240).trim() }));
}

/** Header line of the injected brain-context block. Exported so the capture hook can strip a quoted
 * copy of the block out of answers before storing them (F-5, Plan 105) — otherwise a model that echoes
 * the injected notes gets them re-captured, reinforcing the inject→capture feedback loop. */
export const BRAIN_CONTEXT_HEADER = "## Second Brain (relevant notes)";
/** Explicit end marker for the injected block (Plan 108 P0-1). A note's stored body starts with its own
 * "## Question"/"## Answer" heading (OkfVaultStore.capture), so a raw snippet can embed a "##" heading
 * inside the inject block — the echo-strip used to stop at the FIRST "##" after the header, which could
 * be that embedded heading rather than the block's actual end, leaving the rest of an echoed block (and
 * its stale Q&A) in the captured answer. The end marker gives the strip an unambiguous boundary. */
export const BRAIN_CONTEXT_END = "<!-- /second-brain-context -->";

/** Remove markdown heading markers from a note snippet before embedding it in the inject block — left
 * in place, a snippet starting mid-"## Question"/"## Answer" reads as real document structure inside
 * the block (Plan 108 I-1) and risks the model mistaking a stored question for the current task. */
function sanitizeSnippetForInject(snippet: string): string {
  return snippet.replace(/^#{1,6}\s+/gm, "");
}

/**
 * Truncate to a REAL UTF-8 byte budget (Plan 108 P1-3). `.slice(0, maxBytes)` on a JS string counts
 * UTF-16 code units, not bytes — for CJK text (2-3 bytes/char in UTF-8) that let an inject block grow to
 * roughly 3x its configured byte budget. `Buffer.toString("utf8")` cleanly drops a byte sequence split
 * mid-character at the cut point (replaced with U+FFFD at most once), which is an acceptable cosmetic
 * cost for a hard budget guarantee.
 */
function truncateToByteBudget(text: string, maxBytes: number): { text: string; truncated: boolean } {
  if (Buffer.byteLength(text, "utf8") <= maxBytes) return { text, truncated: false };
  return { text: Buffer.from(text, "utf8").subarray(0, maxBytes).toString("utf8"), truncated: true };
}

function formatHits(hits: Array<{ note: BrainNote; snippet: string }>, maxBytes: number): string {
  const blocks = hits.map((hit) => `### ${hit.note.title}\n${sanitizeSnippetForInject(hit.snippet)}`);
  const joined = `${BRAIN_CONTEXT_HEADER}\n${blocks.join("\n\n")}\n${BRAIN_CONTEXT_END}`;
  const { text, truncated } = truncateToByteBudget(joined, maxBytes);
  return truncated ? `${text}\n…(brain context truncated)` : text;
}

/**
 * Build the agent-context inject block per `secondBrain.retrieval.mode`:
 *  - "vectorless" (default): indexGuidedSearch only, gated by `injectFloor`. No embeddings touched.
 *  - "vector": the store's semantic (embedding) search only, gated by a fixed relevance floor.
 *  - "hybrid": vectorless first; if nothing clears the floor, fall back to semantic then lexical.
 * Returns undefined when nothing relevant is found — callers must not inject an empty block.
 */
export async function renderVaultContext(
  store: OkfVaultStore,
  prompt: string,
  retrieval: BrainRetrievalSettings,
  maxBytes = 3000,
): Promise<string | undefined> {
  const limit = Math.max(1, retrieval.maxNotes);
  if (retrieval.mode !== "vector") {
    const hits = (await indexGuidedSearch(store, prompt, limit)).filter((h) => h.score >= retrieval.injectFloor);
    if (hits.length > 0) return formatHits(hits, maxBytes);
    if (retrieval.mode === "vectorless") return undefined;
  }
  // "vector" mode, or "hybrid" falling back after an empty vectorless pass.
  let semantic: BrainSemanticHit[];
  try {
    semantic = (await store.semanticSearch(prompt, limit)).filter((h) => h.score >= 0.2);
  } catch {
    semantic = [];
  }
  if (semantic.length > 0) return formatHits(semantic, maxBytes);
  const lexical = (await store.search(prompt, limit)).filter((h) => h.score >= retrieval.injectFloor);
  return lexical.length > 0 ? formatHits(lexical, maxBytes) : undefined;
}
