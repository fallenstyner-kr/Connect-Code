import { mkdir, readFile, readdir, rename, writeFile, unlink } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { SecondBrainSettings } from "../../config/schema.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { redactSecrets } from "../../context/SecondBrain.js";
import { CONNECT_CODE_VERSION } from "../../version.js";
import { type BrainEmbedder, createBrainEmbedder } from "./BrainEmbedder.js";
import { BrainVectorStore } from "./BrainVectorStore.js";
import { type BrainGraph, buildBrainGraph, applyDegrees } from "./BrainGraph.js";

/**
 * Plan 90 — Second Brain vault store: an Open Knowledge Format (OKF v0.2 since 2026-10-15; v0.1 before, Google Cloud) bundle that
 * doubles as an Obsidian vault (plain markdown + YAML frontmatter + `[[wikilinks]]`), compiled
 * OpenKB-style (raw -> concept/entity/summary pages with cross-document synthesis). VSIX and CLI
 * share this through the runtime environment.
 *
 * Layout under `secondBrain.path` (default `~/.connect-code/brain`):
 *   index.md        — OKF reserved: progressive-disclosure directory listing (no frontmatter).
 *   log.md          — OKF reserved: change history, ISO date headings, newest first.
 *   concepts/*.md   — type: concept  (LLM-compiled knowledge pages).
 *   entities/*.md   — type: entity   (auto-extracted people/orgs/places/products).
 *   summaries/*.md  — type: summary  (per-source-document overviews).
 *   raw/*.md        — type: raw      (verbatim Q&A archive; never searched, never linked).
 *   vectors.jsonl   — optional derived vector index (search polyfill, not the source of truth).
 *
 * Every non-reserved `.md` file's OKF concept ID is its path relative to the vault root with the
 * `.md` suffix removed (e.g. `concepts/cache-invalidation.md` -> `concepts/cache-invalidation`) —
 * this is also what `[[wikilink]]`-style and OKF bundle-relative markdown links resolve against.
 * Secrets are redacted before anything is written; the store never throws into the runtime path.
 *
 * OKF v0.2 (2026-10-15) — what changed for this store (spec §13):
 *   - `timestamp` is superseded by `generated: { by, at }`. `by` is an actor (§7): `connect-code/<version>`
 *     for what the app/agent produced, `human:local-user` for text a person typed (`/brain save`) — the
 *     spec makes `human:` a MUST for hand-authored content. `at` is the last meaningful content change.
 *   - Provenance goes in `sources` (§5.1). Compiled concept/entity/summary pages point at the raw note
 *     they were compiled from by bundle path (`/raw/<id>`), accumulated across re-compiles.
 *   - The root `index.md` may carry `okf_version: "0.2"` as its only frontmatter (§8, §12).
 *   - `log.md` entries carry the conventional **Creation** / **Update** labels (§9).
 * Conformance stays permissive (§11): a note with only v0.1 fields is still conformant, so
 * `validateConformance` counts those separately instead of reporting them as issues, and
 * `migrateToOkfV02` ports them in place (one frontmatter line, body untouched).
 * `id` / `source` / `createdAt` / `updatedAt` / raw `sessionId` / `compiled*` stay as extension keys —
 * the spec allows extra keys, and existing readers depend on them.
 */

/** OKF version this store writes. */
export const OKF_VERSION = "0.2";
/** Actor for content this app/agent produced (§7 `<producer>/<version>`). */
const PRODUCER_ACTOR = `connect-code/${CONNECT_CODE_VERSION}`;
/** Actor for hand-authored content (§7 MUST use `human:`). Deliberately not the OS account name — that
 * would put a personal identifier into every note of a vault that may be synced or shared. */
const HUMAN_ACTOR = "human:local-user";
/** Actor for content ported from v0.1: which app version produced it was never recorded. */
const LEGACY_ACTOR = "connect-code/unknown";
/** Bound on accumulated provenance per note — a long-lived topic re-compiled many times. */
const MAX_NOTE_SOURCES = 20;

/** OKF v0.2 `sources[]` entry (§5.1). Only the fields this store writes; others are preserved on read. */
export interface BrainSource {
  /** Join key for footnotes — here the raw note id. */
  id: string;
  /** Bundle-absolute path (`/raw/<id>`) or absolute URL (§6.2). */
  resource: string;
}

export type BrainNoteType = "concept" | "entity" | "summary";

export interface BrainNote {
  /** OKF concept ID: vault-relative path with `.md` removed (e.g. "concepts/cache-invalidation"). */
  id: string;
  type: BrainNoteType;
  title: string;
  description?: string;
  tags: string[];
  source: "user" | "session" | "goal" | "plan" | "tool";
  createdAt: string;
  updatedAt: string;
  /** Note body below the frontmatter (markdown). */
  body: string;
  /** Absolute file path of the note. */
  file: string;
  /** OKF v0.2 `generated.by` (§5.2). Undefined for a v0.1 note that has not been ported yet. */
  generatedBy?: string;
  /** OKF v0.2 `sources` (§5.1). */
  sources?: BrainSource[];
}

export interface BrainSearchHit {
  note: BrainNote;
  score: number;
  /** Short context around the first content match (or the body head). */
  snippet: string;
}

export interface BrainSemanticHit {
  note: BrainNote;
  /** Cosine similarity in [0, 1]. */
  score: number;
  snippet: string;
}

export interface BrainCaptureInput {
  /** The answer/content to store (markdown). */
  content: string;
  /** Optional originating question/prompt, stored alongside the answer. */
  question?: string;
  title?: string;
  /** OKF-recommended one-sentence summary for index.md previews and search. */
  description?: string;
  tags?: string[];
  source?: BrainNote["source"];
  /** Which vault section to write into. Defaults to "concept". */
  type?: BrainNoteType;
  /** OKF v0.2 provenance — merged with the sources an existing same-title note already lists. */
  sources?: BrainSource[];
}

/**
 * Raw layer: the verbatim question+answer of a run, stored immediately and untouched. It is the
 * permanent archive — never embedded or searched. A later batch (OpenKbCompiler) reads pending raw
 * (compiled=false), compiles it into concept/entity/summary pages, then flips compiled=true. Scoped
 * by sessionId so the compile batch can run "at session end" (process other sessions' raw, leave the
 * live one pending).
 */
export interface BrainRawNote {
  id: string;
  sessionId: string;
  createdAt: string;
  compiled: boolean;
  question: string;
  answer: string;
  /** Plan 108 (P2-1): number of times OpenKbCompiler has tried and failed to compile this note (empty
   * LLM response, timeout, or a thrown error). Defaults to 0 for notes written before this field existed. */
  compileAttempts: number;
  /** Plan 108 (P2-1): true when compileAttempts hit MAX_RAW_COMPILE_ATTEMPTS and the note was force-
   * marked compiled to stop consuming a batch slot every trigger — distinct from a genuine successful
   * compile, so `/brain status`-style diagnostics can still surface it as unresolved. */
  compileSkipped?: boolean;
  /** Absolute file path of the raw note. */
  file: string;
  /** OKF v0.2 `generated.by` — kept across re-renders (marking compiled is not a content change). */
  generatedBy?: string;
}

export interface BrainRawCaptureInput {
  answer: string;
  question?: string;
  sessionId?: string;
}

export interface BrainRawFilter {
  sessionId?: string;
  excludeSessionId?: string;
  /** Plan 110/111 (B-2): only include raw notes captured strictly before this ISO timestamp. Lets a
   * VSIX post-run compile trigger process the CURRENT session's older pending raw (unlike
   * excludeSessionId, which blocks the whole session) while still excluding the very note this run's
   * own turn just captured — the self-reinforcement loop excludeSessionId was originally added to
   * prevent (Plan 105 F-3). */
  olderThan?: string;
}

/** Result of a cleanup pass over the raw + concept/entity/summary layers. */
export interface BrainCleanupResult {
  /** Notes deleted because their content looked like orchestration-internal narration. */
  removedNarration: number;
  /** Notes deleted because an earlier note in the same layer had identical normalized content. */
  removedDuplicates: number;
  /** Total notes scanned across all layers. */
  scanned: number;
}

export interface OkfConformanceIssue {
  file: string;
  reason: string;
}

export interface OkfConformanceResult {
  ok: boolean;
  scanned: number;
  issues: OkfConformanceIssue[];
  /** Files that still use v0.1 fields only (`timestamp`, no `generated`). Conformant (§11 is
   * permissive) — reported so `/brain validate` can point at `/brain migrate`, not as an issue. */
  legacyV01: number;
}

/** Result of porting a v0.1 vault to v0.2 frontmatter. */
export interface OkfV02MigrationResult {
  /** Files whose frontmatter was rewritten. */
  migrated: number;
  /** Files left untouched because they have no readable frontmatter block. */
  skipped: number;
}

/** Most recent notes loaded per search/link pass; keeps reads bounded on large vaults. */
const MAX_SEARCH_NOTES = 500;
const MAX_RELATED_LINKS = 5;
const DEFAULT_MAX_CAPTURE_CHARS = 12000;
// Minimum cosine similarity for a note to be auto-injected as context. The local hash embedder gives
// unrelated short texts a small positive cosine (~0.1–0.16) while real matches score ~0.5+, so a 0.2
// floor keeps near-random notes out of every prompt. Explicit searches (/brain query, brain_query)
// are unfiltered — this floor is only for silent context injection.
const MIN_SEMANTIC_INJECT_SCORE = 0.2;
// Plan 69 (SB-4), carried forward as secondBrain.retrieval.injectFloor: minimum lexical score for
// SILENT auto-injection. A single shared token scores low; requiring >=2 keeps weakly-related notes
// out of every prompt. Explicit /brain search stays unfiltered.
const DEFAULT_MIN_LEXICAL_INJECT_SCORE = 2;
// Plan 69 (SB-3): how many of the most recent raw notes to scan for an identical answer before
// writing a new one. Bounds dedup cost; the narration loop re-emits the same text within a short window.
const DEDUP_SCAN_LIMIT = 50;
// Plan 108 (P2-1): a raw note that fails to compile this many times is force-marked compiled+skipped
// instead of retrying forever — each attempt costs a ~60s bounded LLM call (OpenKbCompiler.generatePage).
// Exported so OpenKbCompiler's batch logging can report "attempt N/MAX" without duplicating the constant.
export const MAX_RAW_COMPILE_ATTEMPTS = 3;

/** Normalize text for duplicate detection: collapse whitespace + lowercase. */
function normalizeForDedup(text: string): string {
  return text.replace(/\s+/g, " ").trim().toLowerCase();
}

// Plan 70: structural markers of orchestration-internal narration (plan decomposition / phase
// execution prompts). A parroting weak model re-emits these into its answers; normal user Q&A does
// not carry them. Used by cleanup() to purge legacy pollution captured before Plan 69's SB-1 gate.
const NARRATION_PHASE_ID = /\bphase-\d{10,}/; // epoch-ms phase ids reappear verbatim across sessions
const NARRATION_MARKERS: RegExp[] = [
  /execution contract:/,
  /\bplan_decompose\b/,
  /\bphase_complete\b/,
  /\bdependson=/,
  /\bphase-\d+\s*\[(?:program|edit|verify|review|research)\//, // "phase-1 [program/pending] …" phase line
  /current phase:\s*phase-/,
];

/**
 * Heuristic: true when captured text looks like orchestration-internal narration rather than user
 * knowledge. A single epoch phase id is decisive; otherwise require two distinct structural markers
 * so a note that merely mentions one keyword is not deleted.
 */
export function looksLikeOrchestrationNarration(text: string): boolean {
  const t = text.toLowerCase();
  if (NARRATION_PHASE_ID.test(t)) return true;
  return NARRATION_MARKERS.filter((re) => re.test(t)).length >= 2;
}

export function resolveBrainPath(settings: Pick<SecondBrainSettings, "path">): string {
  const configured = settings.path?.trim();
  if (!configured) return path.join(os.homedir(), ".connect-code", "brain");
  const expanded = configured.startsWith("~")
    ? path.join(os.homedir(), configured.slice(1))
    : configured;
  return path.resolve(expanded);
}

export class OkfVaultStore {
  private readonly basePath: string;
  private readonly maxCaptureChars: number;
  private readonly embeddingEnabled: boolean;
  private readonly embedder: BrainEmbedder;
  private readonly vectors: BrainVectorStore;
  private readonly emitWikilinks: boolean;
  private readonly writeObsidianConfig: boolean;

  constructor(
    settings: Pick<SecondBrainSettings, "path" | "maxCaptureChars"> & Partial<Pick<SecondBrainSettings, "embedding" | "obsidian">>,
    embedder?: BrainEmbedder,
  ) {
    this.basePath = resolveBrainPath(settings);
    this.maxCaptureChars = settings.maxCaptureChars > 0 ? settings.maxCaptureChars : DEFAULT_MAX_CAPTURE_CHARS;
    // Embedding defaults on (local, offline) so vectorization works even for configs predating the
    // setting. An explicit embedder (e.g. remote, resolved with a key) overrides settings.
    this.embeddingEnabled = settings.embedding?.enabled ?? true;
    this.embedder = embedder ?? createBrainEmbedder(settings.embedding);
    this.vectors = new BrainVectorStore(this.basePath);
    this.emitWikilinks = settings.obsidian?.emitWikilinks ?? true;
    this.writeObsidianConfig = settings.obsidian?.writeObsidianConfig ?? false;
  }

  conceptsDir(): string {
    return path.join(this.basePath, "concepts");
  }

  entitiesDir(): string {
    return path.join(this.basePath, "entities");
  }

  summariesDir(): string {
    return path.join(this.basePath, "summaries");
  }

  rawDir(): string {
    return path.join(this.basePath, "raw");
  }

  indexFile(): string {
    return path.join(this.basePath, "index.md");
  }

  logFile(): string {
    return path.join(this.basePath, "log.md");
  }

  private dirFor(type: BrainNoteType): string {
    if (type === "entity") return this.entitiesDir();
    if (type === "summary") return this.summariesDir();
    return this.conceptsDir();
  }

  /** OKF concept ID for a file: its path relative to the vault root, `.md` removed, forward slashes. */
  private conceptId(file: string): string {
    const rel = path.relative(this.basePath, file).split(path.sep).join("/");
    return rel.endsWith(".md") ? rel.slice(0, -3) : rel;
  }

  /** Store a verbatim question+answer to the raw layer (compiled=false). No embedding, no search index. */
  async captureRaw(input: BrainRawCaptureInput): Promise<BrainRawNote> {
    const answer = redactSecrets(input.answer).slice(0, this.maxCaptureChars).trim();
    if (!answer) throw new Error("Second Brain raw capture requires a non-empty answer.");
    const question = input.question ? redactSecrets(input.question).slice(0, 2000).trim() : "";
    // SB-3 (Plan 69): skip writing a duplicate when an identical answer was captured recently. The
    // narration loop re-emits the same text every run; without this the vault floods with copies and
    // the inject→parrot cycle is reinforced. Scan only the most recent notes to bound cost.
    const normalized = normalizeForDedup(answer);
    const recent = (await this.listRaw()).slice(-DEDUP_SCAN_LIMIT);
    const duplicate = recent.find((r) => normalizeForDedup(r.answer) === normalized);
    if (duplicate) return duplicate;
    const id = `br-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    const raw: BrainRawNote = {
      id,
      sessionId: input.sessionId?.trim() || "unknown",
      createdAt: new Date().toISOString(),
      compiled: false,
      question,
      answer,
      compileAttempts: 0,
      file: path.join(this.rawDir(), `${id}.md`),
      generatedBy: PRODUCER_ACTOR,
    };
    await mkdir(this.rawDir(), { recursive: true });
    await writeFile(raw.file, renderRawNote(raw), "utf8");
    return raw;
  }

  /** List raw notes (oldest first, for chronological compilation), optionally filtered by session. */
  async listRaw(filter?: BrainRawFilter & { pendingOnly?: boolean }): Promise<BrainRawNote[]> {
    if (!existsSync(this.rawDir())) return [];
    const files = (await readdir(this.rawDir())).filter((name) => name.endsWith(".md"));
    const out: BrainRawNote[] = [];
    for (const name of files) {
      const file = path.join(this.rawDir(), name);
      try {
        const parsed = parseRawNote(await readFile(file, "utf8"), file);
        if (!parsed) continue;
        if (filter?.pendingOnly && parsed.compiled) continue;
        if (filter?.sessionId && parsed.sessionId !== filter.sessionId) continue;
        if (filter?.excludeSessionId && parsed.sessionId === filter.excludeSessionId) continue;
        if (filter?.olderThan && parsed.createdAt >= filter.olderThan) continue;
        out.push(parsed);
      } catch {
        // Skip unreadable/corrupt raw notes; the store must never break the runtime.
      }
    }
    out.sort((a, b) => a.createdAt.localeCompare(b.createdAt));
    return out;
  }

  /** Raw notes not yet compiled, oldest first. */
  async listPendingRaw(filter?: BrainRawFilter): Promise<BrainRawNote[]> {
    return this.listRaw({ ...filter, pendingOnly: true });
  }

  /** Flip a raw note's compiled flag to true so the batch never reprocesses it. */
  async markRawCompiled(id: string): Promise<void> {
    const file = path.join(this.rawDir(), `${id}.md`);
    if (!existsSync(file)) return;
    try {
      const parsed = parseRawNote(await readFile(file, "utf8"), file);
      if (!parsed || parsed.compiled) return;
      parsed.compiled = true;
      await writeFile(file, renderRawNote(parsed), "utf8");
    } catch {
      // Best-effort — a failed flag flip just means the entry is retried on the next batch.
    }
  }

  /**
   * Plan 108 (P2-1): record one failed compile attempt for a raw note (empty LLM response, timeout, or
   * a thrown error). Once compileAttempts reaches MAX_RAW_COMPILE_ATTEMPTS, the note is force-marked
   * compiled+compileSkipped so a persistently-failing note (e.g. a provider that is down, or content the
   * model can never usefully summarize) does not consume a batch slot and an LLM call on every future
   * trigger, forever. Returns the new attempt count, or -1 if the note could not be read/updated.
   */
  async recordRawCompileAttempt(id: string): Promise<number> {
    const file = path.join(this.rawDir(), `${id}.md`);
    if (!existsSync(file)) return -1;
    try {
      const parsed = parseRawNote(await readFile(file, "utf8"), file);
      if (!parsed || parsed.compiled) return -1;
      parsed.compileAttempts += 1;
      if (parsed.compileAttempts >= MAX_RAW_COMPILE_ATTEMPTS) {
        parsed.compiled = true;
        parsed.compileSkipped = true;
      }
      await writeFile(file, renderRawNote(parsed), "utf8");
      return parsed.compileAttempts;
    } catch {
      // Best-effort — a failed update just means the attempt count under-reports; retried next batch.
      return -1;
    }
  }

  /**
   * Purge polluted notes from every layer: orchestration-internal narration (plan decomposition /
   * phase execution the model parroted) and within-layer duplicates (identical normalized content).
   * Used by `/brain cleanup` and run automatically on `/compact`. Dedup is per-layer so a concept note
   * legitimately derived from a raw note is never deleted as its "duplicate". Rebuilds the vector
   * index and index.md when concept/entity/summary notes were removed. Best-effort: a failed delete is
   * skipped, never thrown.
   */
  async cleanup(): Promise<BrainCleanupResult> {
    const raw = await this.listRaw();
    const rawRes = await this.cleanupLayer(raw.map((r) => ({ file: r.file, content: r.answer, createdAt: r.createdAt })));
    const notes = await this.list(MAX_SEARCH_NOTES);
    const noteRes = await this.cleanupLayer(notes.map((n) => ({ file: n.file, content: n.body, createdAt: n.createdAt })));
    // Concept/entity/summary notes feed the vector index and index.md; rebuild both from survivors.
    if (noteRes.removedNarration + noteRes.removedDuplicates > 0) {
      await this.reindex().catch(() => 0);
      await this.rebuildIndex().catch(() => undefined);
    }
    return {
      removedNarration: rawRes.removedNarration + noteRes.removedNarration,
      removedDuplicates: rawRes.removedDuplicates + noteRes.removedDuplicates,
      scanned: raw.length + notes.length,
    };
  }

  /** Clean a single layer: drop narration files first, then within-layer duplicates (keep the oldest). */
  private async cleanupLayer(items: Array<{ file: string; content: string; createdAt: string }>): Promise<Omit<BrainCleanupResult, "scanned">> {
    let removedNarration = 0;
    let removedDuplicates = 0;
    const seen = new Set<string>();
    const sorted = [...items].sort((a, b) => a.createdAt.localeCompare(b.createdAt));
    for (const item of sorted) {
      if (looksLikeOrchestrationNarration(item.content)) {
        if (await this.unlinkQuiet(item.file)) removedNarration += 1;
        continue;
      }
      const key = normalizeForDedup(item.content);
      if (!key) continue;
      if (seen.has(key)) {
        if (await this.unlinkQuiet(item.file)) removedDuplicates += 1;
      } else {
        seen.add(key);
      }
    }
    return { removedNarration, removedDuplicates };
  }

  /** Delete a note file, swallowing errors (already gone / permission). Returns true when removed. */
  private async unlinkQuiet(file: string): Promise<boolean> {
    try {
      await unlink(file);
      return true;
    } catch {
      return false;
    }
  }

  /** Process content into an OKF concept/entity/summary page and persist it. Returns the stored note. */
  async capture(input: BrainCaptureInput): Promise<BrainNote> {
    const content = redactSecrets(input.content).slice(0, this.maxCaptureChars).trim();
    if (!content) throw new Error("Second Brain capture requires non-empty content.");
    const question = input.question ? redactSecrets(input.question).slice(0, 1000).trim() : undefined;
    const type: BrainNoteType = input.type ?? "concept";
    const now = new Date().toISOString();
    const title = sanitizeTitle(input.title ?? deriveTitle(content));
    const description = truncateUnits(cleanMetaText(input.description ?? "").trim(), 300) || undefined;
    const tags = uniqueTags([...(input.tags ?? []), ...deriveTags(content)]);
    const dir = this.dirFor(type);
    // Cross-document synthesis (OpenKB-style "creates or updates"): a note of the SAME type+title
    // already on disk is UPDATED in place (same file, original createdAt kept) instead of getting a
    // fresh numbered filename — otherwise every re-compile of the same topic piles up duplicate pages.
    const existing = (await this.list(MAX_SEARCH_NOTES, type)).find((n) => n.title.toLowerCase() === title.toLowerCase());
    const file = existing ? existing.file : path.join(dir, await this.uniqueFilename(dir, slugify(title)));
    const id = this.conceptId(file);
    const createdAt = existing?.createdAt ?? now;
    const related = await this.findRelatedConcepts(id, title, content);
    const sections = [
      question ? `## Question\n\n${question}` : "",
      `## Answer\n\n${content}`,
      this.renderRelatedSection(related),
    ].filter(Boolean);
    const body = sections.join("\n\n");
    const source = input.source ?? "session";
    // OKF v0.2: new content → `generated.by` is whoever produced THIS content (§5.2), and provenance
    // accumulates across re-compiles of the same topic instead of being replaced by the latest raw.
    const sources = mergeSources(existing?.sources, input.sources);
    const note: BrainNote = { id, type, title, description, tags, source, createdAt, updatedAt: now, body, file, generatedBy: actorFor(source), sources };
    await mkdir(dir, { recursive: true });
    await writeFile(file, renderNote(note), "utf8");
    // Knowledge-aligned vectorization: index the note for semantic retrieval. Best-effort — a failed
    // embedding (e.g. remote endpoint down) must never break capture or the runtime path.
    await this.indexVector(note).catch(() => undefined);
    await this.rebuildIndex().catch(() => undefined);
    await this.appendLog([`**${existing ? "Update" : "Creation"}** ${type}: [${title}](/${id})`]).catch(() => undefined);
    return note;
  }

  /** Pick a collision-free filename under `dir` for a new note's slug. */
  private async uniqueFilename(dir: string, slug: string): Promise<string> {
    const base = slug || "note";
    if (!existsSync(path.join(dir, `${base}.md`))) return `${base}.md`;
    for (let i = 2; i < 100; i += 1) {
      const candidate = `${base}-${i}.md`;
      if (!existsSync(path.join(dir, candidate))) return candidate;
    }
    return `${base}-${Date.now().toString(36)}.md`;
  }

  /** Embed a note's title+body and upsert it into the vector index. */
  private async indexVector(note: BrainNote): Promise<void> {
    if (!this.embeddingEnabled) return;
    const vector = await this.embedder.embed(`${note.title}\n${note.body}`);
    await this.vectors.upsert({ id: note.id, title: note.title, model: this.embedder.model, vector, updatedAt: note.updatedAt });
  }

  /**
   * Semantic search: embed the query and rank notes by cosine similarity in the same embedding space.
   * Returns nothing when vectorization is disabled or no same-model vectors exist (run reindex first).
   */
  async semanticSearch(query: string, limit = 5): Promise<BrainSemanticHit[]> {
    if (!this.embeddingEnabled || !query.trim()) return [];
    const queryVector = await this.embedder.embed(query);
    const hits = await this.vectors.search(queryVector, this.embedder.model, limit);
    if (hits.length === 0) return [];
    const byId = new Map((await this.list()).map((n) => [n.id, n]));
    const results: BrainSemanticHit[] = [];
    for (const hit of hits) {
      const note = byId.get(hit.id);
      if (note) results.push({ note, score: hit.score, snippet: makeSnippet(note.body, -1) });
    }
    return results;
  }

  /**
   * Hybrid search: blend normalized lexical score with semantic cosine so exact-keyword and
   * meaning-based matches both surface. Falls back to lexical-only when no vectors are available.
   */
  async hybridSearch(query: string, limit = 5): Promise<BrainSearchHit[]> {
    const lexical = await this.search(query, limit * 2);
    const semantic = await this.semanticSearch(query, limit * 2);
    if (semantic.length === 0) return lexical.slice(0, limit);
    const maxLex = Math.max(1, ...lexical.map((h) => h.score));
    const blended = new Map<string, { note: BrainNote; score: number; snippet: string }>();
    for (const h of lexical) blended.set(h.note.id, { note: h.note, score: 0.5 * (h.score / maxLex), snippet: h.snippet });
    for (const h of semantic) {
      const existing = blended.get(h.note.id);
      if (existing) existing.score += 0.5 * h.score;
      else blended.set(h.note.id, { note: h.note, score: 0.5 * h.score, snippet: h.snippet });
    }
    return [...blended.values()].sort((a, b) => b.score - a.score).slice(0, limit);
  }

  /**
   * Rebuild the vector index from all notes with the current embedder. Use after enabling embedding,
   * switching local↔remote, or to backfill notes captured before vectorization existed.
   */
  async reindex(): Promise<number> {
    if (!this.embeddingEnabled) return 0;
    const notes = await this.list();
    const records = [];
    for (const note of notes) {
      try {
        const vector = await this.embedder.embed(`${note.title}\n${note.body}`);
        records.push({ id: note.id, title: note.title, model: this.embedder.model, vector, updatedAt: note.updatedAt });
      } catch {
        // Skip a note that fails to embed (e.g. transient remote error) rather than aborting the rebuild.
      }
    }
    await this.vectors.replaceAll(records);
    return records.length;
  }

  /** Number of indexed vectors. */
  async vectorCount(): Promise<number> {
    return this.vectors.count();
  }

  /** List concept+entity+summary notes (most recently updated first, bounded), optionally by type. */
  async list(limit = MAX_SEARCH_NOTES, type?: BrainNoteType): Promise<BrainNote[]> {
    const types: BrainNoteType[] = type ? [type] : ["concept", "entity", "summary"];
    const notes: BrainNote[] = [];
    for (const t of types) {
      const dir = this.dirFor(t);
      if (!existsSync(dir)) continue;
      const files = (await readdir(dir)).filter((name) => name.endsWith(".md"));
      for (const name of files) {
        const file = path.join(dir, name);
        try {
          const parsed = parseNote(await readFile(file, "utf8"), file, t);
          if (parsed) notes.push(parsed);
        } catch {
          // Skip unreadable/corrupt notes; the store must never break the runtime.
        }
      }
    }
    notes.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
    return notes.slice(0, limit);
  }

  /** Lexical search: token scoring over title (x3), tags (x2), and content (x1, capped). */
  async search(query: string, limit = 5): Promise<BrainSearchHit[]> {
    const tokens = tokenize(query);
    if (tokens.length === 0) return [];
    const hits: BrainSearchHit[] = [];
    for (const note of await this.list()) {
      const titleLower = note.title.toLowerCase();
      const tagsLower = note.tags.join(" ").toLowerCase();
      const bodyLower = note.body.toLowerCase();
      let score = 0;
      let firstMatch = -1;
      for (const token of tokens) {
        if (scanToken(titleLower, token, 1).count > 0) score += 3;
        if (scanToken(tagsLower, token, 1).count > 0) score += 2;
        const body = scanToken(bodyLower, token, 5);
        score += body.count;
        if (body.count > 0 && firstMatch < 0) firstMatch = body.first;
      }
      if (score > 0) hits.push({ note, score, snippet: makeSnippet(note.body, firstMatch) });
    }
    hits.sort((a, b) => b.score - a.score);
    return hits.slice(0, limit);
  }

  /**
   * Build the knowledge graph (nodes = notes, edges = `[[wiki-links]]` + OKF bundle-relative markdown
   * links). When `semantic` is set and vectorization is enabled, augment with `semantic` edges between
   * notes whose embeddings exceed `threshold` cosine similarity. Best-effort: semantic augmentation
   * that fails (e.g. no vectors yet) leaves the link graph intact.
   */
  async graphify(opts?: { semantic?: boolean; threshold?: number; topK?: number }): Promise<BrainGraph> {
    const notes = await this.list(MAX_SEARCH_NOTES);
    const graph = buildBrainGraph(notes);
    if (opts?.semantic && this.embeddingEnabled && notes.length > 1) {
      try {
        await this.augmentWithSemanticEdges(graph, notes, opts.threshold ?? 0.6, opts.topK ?? 3);
      } catch {
        // Leave the link graph as-is if embedding/search fails.
      }
    }
    return graph;
  }

  /** Add undirected `semantic` edges between embedding-similar notes, skipping pairs already linked. */
  private async augmentWithSemanticEdges(graph: BrainGraph, notes: BrainNote[], threshold: number, topK: number): Promise<void> {
    // Pairs (undirected) that already have any edge — never duplicate a link as a semantic edge.
    const existing = new Set<string>();
    const pairKey = (a: string, b: string) => (a < b ? `${a}|${b}` : `${b}|${a}`);
    for (const edge of graph.edges) existing.add(pairKey(edge.from, edge.to));
    const nodeIndex = new Map(graph.nodes.map((n) => [n.id, n]));
    // Reuse stored vectors instead of re-embedding every note on each graphify call.
    // For remote embedders this avoids N HTTP calls; local embedding is cheap but consistency matters.
    // Notes without a stored vector (not yet indexed) fall back to on-demand embedding.
    const storedByNoteId = new Map((await this.vectors.all()).map((r) => [r.id, r.vector]));
    for (const note of notes) {
      const stored = storedByNoteId.get(note.id);
      const vector = stored ?? await this.embedder.embed(`${note.title}\n${note.body}`);
      // topK + 1 because the note itself is its own nearest neighbor.
      const hits = await this.vectors.search(vector, this.embedder.model, topK + 1);
      for (const hit of hits) {
        if (hit.id === note.id || hit.score < threshold) continue;
        const key = pairKey(note.id, hit.id);
        if (existing.has(key) || !nodeIndex.has(hit.id)) continue;
        existing.add(key);
        graph.edges.push({ from: note.id, to: hit.id, kind: "semantic" });
      }
    }
    applyDegrees(new Map(graph.nodes.map((n) => [n.id, n])), graph.edges);
  }

  /** Tag frequency summary (text topology). */
  async topology(): Promise<string> {
    const counts = new Map<string, number>();
    for (const note of await this.list()) {
      for (const tag of note.tags) counts.set(tag, (counts.get(tag) ?? 0) + 1);
    }
    if (counts.size === 0) return "No brain notes.";
    return [...counts.entries()].sort((a, b) => b[1] - a[1]).map(([tag, count]) => `${tag}: ${count}`).join("\n");
  }

  /** Concept id+title of existing notes whose title tokens appear in new content (for related links). */
  private async findRelatedConcepts(newId: string, newTitle: string, content: string): Promise<Array<{ id: string; title: string }>> {
    const contentLower = content.toLowerCase();
    const related: Array<{ id: string; title: string }> = [];
    for (const note of await this.list()) {
      if (note.id === newId) continue;
      const titleTokens = tokenize(note.title).filter((t) => t.length >= 3);
      if (titleTokens.length === 0) continue;
      const matched = titleTokens.filter((t) => contentLower.includes(t));
      if (matched.length >= Math.max(1, Math.ceil(titleTokens.length / 2))) related.push({ id: note.id, title: note.title });
      if (related.length >= MAX_RELATED_LINKS) break;
    }
    return related;
  }

  /**
   * Render the OKF-conformant "related concepts" section: a bundle-relative markdown link per OKF's
   * cross-linking rule, with an inline `[[Title]]` alongside when obsidian.emitWikilinks is on so the
   * vault's Obsidian graph view / backlinks also work. The wikilink targets the TITLE (Obsidian's own
   * link resolution — and BrainGraph's `extractWikiLinks` — is title-based, matching Obsidian's default
   * "shortest path" link format), while the OKF link targets the bundle-relative concept id; BrainGraph
   * resolves both forms to the same node, so either one alone works with Obsidian's app absent entirely.
   */
  private renderRelatedSection(related: Array<{ id: string; title: string }>): string {
    if (related.length === 0) return "";
    const lines = related.map((r) => {
      const okfLink = `[${r.title}](/${r.id})`;
      return this.emitWikilinks ? `- ${okfLink} [[${r.title}]]` : `- ${okfLink}`;
    });
    return `## 관련 개념\n\n${lines.join("\n")}`;
  }

  /**
   * Regenerate `index.md` (OKF reserved, no frontmatter): a type-sectioned bulleted listing of every
   * concept/entity/summary with its OKF bundle-relative link and description — the progressive
   * disclosure entry point OKF specifies, and the candidate set VaultIndexRetriever's vectorless
   * search reasons over. Always rebuilt in full (the vault is bounded, ~500 notes) rather than
   * incrementally patched, so it can never drift out of sync with the notes on disk.
   */
  async rebuildIndex(): Promise<void> {
    const notes = await this.list(MAX_SEARCH_NOTES);
    const byType = (t: BrainNoteType) => notes.filter((n) => n.type === t).sort((a, b) => a.title.localeCompare(b.title));
    // OKF v0.2 §8/§12: the bundle-root index.md is the one place a version may be declared — and that
    // key is its only allowed frontmatter.
    const lines = ["---", `okf_version: "${OKF_VERSION}"`, "---", "", "# Vault Index", ""];
    const section = (title: string, items: BrainNote[]): void => {
      if (items.length === 0) return;
      lines.push(`## ${title}`, "");
      for (const n of items) lines.push(`- [${n.title}](/${n.id})${n.description ? ` — ${n.description}` : ""}`);
      lines.push("");
    };
    section("Concepts", byType("concept"));
    section("Entities", byType("entity"));
    section("Summaries", byType("summary"));
    await mkdir(this.basePath, { recursive: true });
    const text = lines.join("\n").replace(/\n+$/, "\n");
    // Session start rebuilds the index to pick up notes edited outside the app; writing identical
    // bytes would still bump the mtime and churn every sync client on every start (review, #9).
    const current = await readFile(this.indexFile(), "utf8").catch(() => undefined);
    if (current !== text) await writeFile(this.indexFile(), text, "utf8");
    await this.ensureObsidianConfig().catch(() => undefined);
  }

  /**
   * Plan 110/111 (B-5, P2-3): when `obsidian.writeObsidianConfig` is on, create a minimal `.obsidian/`
   * marker so Obsidian recognizes the vault path as a vault. Obsidian itself owns everything under
   * `.obsidian/`, so this only writes an empty `app.json` when none exists — never overwriting a user's
   * real Obsidian settings. No-op (and cheap) when the setting is off or the file already exists.
   */
  private async ensureObsidianConfig(): Promise<void> {
    if (!this.writeObsidianConfig) return;
    const appJson = path.join(this.basePath, ".obsidian", "app.json");
    if (existsSync(appJson)) return;
    await mkdir(path.dirname(appJson), { recursive: true });
    await writeFile(appJson, "{}\n", "utf8");
  }

  /**
   * Append entries to `log.md` (OKF reserved: ISO date headings, newest first). A same-day heading
   * gets new bullets appended under it; a new day's heading is inserted right after the title line —
   * above every older block — which keeps the file newest-first without re-sorting existing entries.
   */
  async appendLog(entries: string[]): Promise<void> {
    if (entries.length === 0) return;
    const file = this.logFile();
    const today = new Date().toISOString().slice(0, 10);
    let existing = "";
    try {
      existing = await readFile(file, "utf8");
    } catch {
      // No log yet.
    }
    if (!existing.trim()) existing = "# Vault Log\n";
    const heading = `## ${today}`;
    const headingIdx = existing.indexOf(`${heading}\n`);
    if (headingIdx >= 0) {
      const insertAt = headingIdx + heading.length + 1;
      const bullets = `${entries.map((e) => `- ${e}`).join("\n")}\n`;
      existing = existing.slice(0, insertAt) + bullets + existing.slice(insertAt);
    } else {
      const titleEnd = existing.indexOf("\n") + 1;
      const block = `\n${heading}\n${entries.map((e) => `- ${e}`).join("\n")}\n`;
      existing = existing.slice(0, titleEnd) + block + existing.slice(titleEnd);
    }
    await mkdir(this.basePath, { recursive: true });
    await writeFile(file, existing, "utf8");
  }

  /**
   * OKF v0.2 conformance check (§11): every non-reserved `.md` file must have parseable YAML frontmatter
   * with a non-empty `type`; the root `index.md` may carry only `okf_version` as frontmatter (§8);
   * `log.md` date headings must be `YYYY-MM-DD` (§9). When the optional `generated` family is present
   * its `by` is required (§5.2). Notes with only v0.1 fields are conformant — counted in `legacyV01`,
   * never reported as issues. Used by `/brain validate`.
   */
  async validateConformance(): Promise<OkfConformanceResult> {
    const issues: OkfConformanceIssue[] = [];
    let scanned = 0;
    let legacyV01 = 0;
    const dirs: Array<{ dir: string; expectedType: string }> = [
      { dir: this.conceptsDir(), expectedType: "concept" },
      { dir: this.entitiesDir(), expectedType: "entity" },
      { dir: this.summariesDir(), expectedType: "summary" },
      { dir: this.rawDir(), expectedType: "raw" },
    ];
    for (const { dir, expectedType } of dirs) {
      if (!existsSync(dir)) continue;
      for (const name of await readdir(dir)) {
        if (!name.endsWith(".md")) continue;
        scanned += 1;
        const file = path.join(dir, name);
        const raw = await readFile(file, "utf8").catch(() => "");
        const fm = readFrontmatterMap(raw);
        if (!fm) {
          issues.push({ file, reason: "missing or unparseable YAML frontmatter" });
          continue;
        }
        const type = unquoteYamlScalar(fm.get("type") ?? "");
        if (!type) issues.push({ file, reason: "missing required 'type' field" });
        else if (type !== expectedType) issues.push({ file, reason: `type '${type}' does not match its directory (expected '${expectedType}')` });
        const generated = fm.get("generated");
        if (generated !== undefined && !parseFlowMapping(generated).get("by")) {
          issues.push({ file, reason: "generated.by is required when 'generated' is present (OKF v0.2 §5.2)" });
        }
        if (v02PortPlan(fm) !== "none") legacyV01 += 1;
      }
    }
    if (existsSync(this.indexFile())) {
      const idx = normalizeEol(await readFile(this.indexFile(), "utf8").catch(() => ""));
      const fm = readFrontmatterMap(idx);
      const extraKeys = fm ? [...fm.keys()].filter((key) => key !== "okf_version") : [];
      if (/^---\n/.test(idx) && (!fm || extraKeys.length > 0)) {
        issues.push({ file: this.indexFile(), reason: `index.md is an OKF reserved file — only the root index may carry frontmatter, and only 'okf_version'${extraKeys.length > 0 ? ` (found: ${extraKeys.join(", ")})` : ""}` });
      }
    }
    if (existsSync(this.logFile())) {
      const log = normalizeEol(await readFile(this.logFile(), "utf8").catch(() => ""));
      const bad = log.split("\n").filter((line) => /^##\s/.test(line) && !/^## \d{4}-\d{2}-\d{2}\s*$/.test(line));
      if (bad.length > 0) issues.push({ file: this.logFile(), reason: `log.md date headings must be YYYY-MM-DD (OKF §9): ${bad.slice(0, 3).join(" | ")}` });
    }
    return { ok: issues.length === 0, scanned, issues, legacyV01 };
  }

  /**
   * Port a v0.1 vault to v0.2 in place (2026-10-15). Idempotent, non-destructive, surgical:
   *
   *   - The top-level `timestamp:` frontmatter line becomes `generated: { by, at }` (same position,
   *     same line ending). `at` is the timestamp value; `by` is `human:local-user` for a note whose
   *     `source` is `user` (§7 MUST), else `connect-code/unknown` — the producing version was never
   *     recorded, and stamping today's version on old content would be a false provenance claim.
   *   - A note that already has `generated` just loses its leftover `timestamp` line.
   *   - Nothing else changes: the body, user-added keys (Obsidian `aliases:` lists …) and line endings
   *     are kept byte-for-byte, because the edit touches one line rather than re-rendering the note.
   *   - A file without a readable frontmatter block is skipped, never rewritten. Nothing is deleted.
   *   - Each rewrite goes to a sibling temp file then `rename`s over the original, so an interrupted
   *     run leaves either the old file or the new one, never half of each.
   *
   * Then rebuilds `index.md` (which now declares `okf_version`) and logs one **Update** line.
   */
  async migrateToOkfV02(): Promise<OkfV02MigrationResult> {
    let migrated = 0;
    let skipped = 0;
    for (const dir of [this.conceptsDir(), this.entitiesDir(), this.summariesDir(), this.rawDir()]) {
      if (!existsSync(dir)) continue;
      for (const name of await readdir(dir).catch(() => [] as string[])) {
        if (!name.endsWith(".md")) continue;
        const file = path.join(dir, name);
        const original = await readFile(file, "utf8").catch(() => undefined);
        if (original === undefined) continue;
        const ported = portFrontmatterToV02(original);
        if (ported === undefined) {
          skipped += 1;
          continue;
        }
        if (ported === original) continue;
        if (await replaceIfUnchanged(file, original, ported)) migrated += 1;
      }
    }
    await this.rebuildIndex().catch(() => undefined);
    if (migrated > 0) {
      await this.appendLog([`**Update** ported ${migrated} note(s) to OKF v${OKF_VERSION} frontmatter (timestamp → generated)`]).catch(() => undefined);
    }
    return { migrated, skipped };
  }

  /**
   * One-time, idempotent, non-destructive migration from the pre-Plan-90 layout (`notes/*.md` with
   * bare id/title/tags/source frontmatter) into the OKF vault (`concepts/*.md` with `type: concept`).
   * The legacy `notes/` directory is left in place — never deleted — so a partially-migrated or
   * externally-backed-up vault never loses data. Re-running after a full migration is a no-op.
   */
  async migrateToOkfVault(): Promise<{ migrated: number }> {
    const legacyDir = path.join(this.basePath, "notes");
    let migrated = 0;
    if (existsSync(legacyDir)) {
      await mkdir(this.conceptsDir(), { recursive: true });
      const files = (await readdir(legacyDir)).filter((name) => name.endsWith(".md"));
      for (const name of files) {
        const targetFile = path.join(this.conceptsDir(), name);
        if (existsSync(targetFile)) continue; // already migrated
        const raw = await readFile(path.join(legacyDir, name), "utf8").catch(() => "");
        const legacy = parseLegacyNote(raw);
        if (!legacy) continue;
        const note: BrainNote = {
          id: this.conceptId(targetFile),
          type: "concept",
          title: legacy.title,
          tags: legacy.tags,
          source: legacy.source,
          createdAt: legacy.createdAt,
          updatedAt: legacy.updatedAt,
          body: legacy.body,
          file: targetFile,
          generatedBy: legacy.source === "user" ? HUMAN_ACTOR : LEGACY_ACTOR,
        };
        await writeFile(targetFile, renderNote(note), "utf8");
        migrated += 1;
      }
    }
    await this.rebuildIndex().catch(() => undefined);
    if (migrated > 0) await this.appendLog([`migrated ${migrated} legacy note(s) from notes/ into concepts/`]).catch(() => undefined);
    return { migrated };
  }
}

function deriveTitle(content: string): string {
  const heading = content.match(/^#{1,3}\s+(.+)$/m);
  if (heading) return heading[1].trim();
  const firstLine = content.split("\n").map((l) => l.trim()).find((l) => l.length > 0) ?? "Untitled note";
  return firstLine;
}

function sanitizeTitle(title: string): string {
  const cleaned = cleanMetaText(title).replace(/[#*`[\]|]/g, "").trim();
  return truncateUnits(cleaned || "Untitled note", 80);
}

function deriveTags(content: string): string[] {
  const tags = new Set<string>();
  // Fenced code block languages make natural wiki tags (```ts, ```python …).
  for (const match of content.matchAll(/^```([a-zA-Z][\w+-]*)/gm)) tags.add(match[1].toLowerCase());
  return [...tags].slice(0, 5);
}

function uniqueTags(tags: string[]): string[] {
  return [...new Set(tags.map((t) => cleanMetaText(t).trim().toLowerCase()).filter(Boolean))].slice(0, 10);
}

// Word characters for tokenizing/slugs: latin + digits, Hangul jamo/syllables, kana, CJK ideographs.
const WORD_CHARS = "a-z0-9\\u3131-\\u318e\\uac00-\\ud7a3\\u3040-\\u30ff\\u4e00-\\u9fff";
const NON_WORD_RE = new RegExp(`[^${WORD_CHARS}]+`, "g");

function slugify(title: string): string {
  const slug = title.toLowerCase().replace(NON_WORD_RE, "-").replace(/^-+|-+$/g, "").slice(0, 40);
  return slug || "note";
}

function tokenize(value: string): string[] {
  return [...new Set(value.toLowerCase().split(NON_WORD_RE).filter((t) => t.length >= 2))].slice(0, 20);
}

/**
 * Count token matches (capped) and the first match offset. ASCII tokens match on word boundaries so
 * short tokens like "no" don't hit inside "Notes"/"Nothing"; CJK tokens use substring matching
 * (Korean is agglutinative, so "배포" should match "배포할" and "배포는").
 */
function scanToken(haystack: string, token: string, cap: number): { count: number; first: number } {
  let count = 0;
  let first = -1;
  if (/^[a-z0-9]+$/.test(token)) {
    const pattern = new RegExp(`\\b${token}\\b`, "g");
    let match: RegExpExecArray | null;
    while (count < cap && (match = pattern.exec(haystack)) !== null) {
      if (first < 0) first = match.index;
      count += 1;
    }
    return { count, first };
  }
  let index = haystack.indexOf(token);
  while (index >= 0 && count < cap) {
    if (first < 0) first = index;
    count += 1;
    index = haystack.indexOf(token, index + token.length);
  }
  return { count, first };
}

function makeSnippet(body: string, around: number, width = 240): string {
  const start = around < 0 ? 0 : Math.max(0, around - Math.floor(width / 3));
  const slice = body.slice(start, start + width).trim();
  return `${start > 0 ? "…" : ""}${slice}${start + width < body.length ? "…" : ""}`;
}

/** Windows line endings are valid YAML; normalize before parsing so a vault edited on Windows
 * (Obsidian keeps CRLF) is read instead of silently skipped. Writers never call this on file content. */
function normalizeEol(text: string): string {
  return text.replace(/\r\n/g, "\n");
}

/** The frontmatter block, on EOL-normalized text. One definition for every reader AND the v0.2 port,
 * so they can never disagree about where the frontmatter ends (independent review, 2026-10-15). */
const FRONTMATTER_RE = /^---[ \t]*\n([\s\S]*?)\n---[ \t]*(?:\n|$)/;

/**
 * Read a file's top-level frontmatter keys into a Map of raw (still-quoted) values. Returns undefined
 * when there is no well-formed `---` block at the start of the file.
 *
 * A key with an empty inline value followed by indented lines is a YAML block collection — what
 * Obsidian's properties editor writes (`tags:\n  - a`) and a valid v0.2 shape for `generated` /
 * `sources`. It is folded into the equivalent flow text so the flow parsers below read both forms.
 * Indented lines are never taken as keys of their own.
 */
function readFrontmatterMap(content: string): Map<string, string> | undefined {
  const match = normalizeEol(content).match(FRONTMATTER_RE);
  if (!match) return undefined;
  const meta = new Map<string, string>();
  const lines = match[1].split("\n");
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^\s/.test(line)) continue;
    const colon = line.indexOf(":");
    if (colon <= 0) continue;
    let value = line.slice(colon + 1).trim();
    if (value === "") {
      const block: string[] = [];
      while (i + 1 < lines.length && /^\s+\S/.test(lines[i + 1])) {
        i += 1;
        block.push(lines[i]);
      }
      if (block.length > 0) value = blockToFlow(block);
    }
    meta.set(line.slice(0, colon).trim(), value);
  }
  return meta;
}

const BLOCK_KEY_RE = /^([A-Za-z_][\w-]*):(?:\s+(.*))?$/;

/** Re-scalar a block value for flow text: unquote, then quote again only if flow context needs it. */
function flowValue(raw: string): string {
  return yamlScalar(unquoteYamlScalar(raw));
}

/** One level of YAML block sequence / mapping (with mapping items) → flow text. */
function blockToFlow(block: string[]): string {
  const indent = Math.min(...block.map((l) => l.match(/^\s*/)?.[0].length ?? 0));
  const lines = block.map((l) => l.slice(indent));
  const mapping = (pairs: string[]): string => {
    const parts: string[] = [];
    for (const pair of pairs) {
      const m = pair.trim().match(BLOCK_KEY_RE);
      if (m) parts.push(`${m[1]}: ${flowValue(m[2] ?? "")}`);
    }
    return `{ ${parts.join(", ")} }`;
  };
  if (!lines[0].startsWith("-")) return mapping(lines);
  const items: string[][] = [];
  for (const line of lines) {
    if (/^-(\s|$)/.test(line)) items.push([line.replace(/^-\s*/, "")]);
    else if (items.length > 0) items[items.length - 1].push(line);
  }
  return `[${items.map((item) => (BLOCK_KEY_RE.test(item[0].trim()) ? mapping(item) : flowValue(item.join(" ")))).join(", ")}]`;
}

/**
 * A value as a YAML scalar that stays parseable (OKF §11-1) in block AND flow context. Plain when
 * safe; otherwise a JSON string, which is a valid YAML double-quoted scalar. Before v0.2 the writer
 * emitted values bare, so a title like "Cache: invalidation" produced frontmatter real YAML parsers
 * reject.
 */
function yamlScalar(value: string): string {
  const needsQuote = value === ""
    || /^[\s\-?:,[\]{}#&*!|>'"%@`]/.test(value)
    || /\s$/.test(value)
    || /:\s|:$|\s#|[,[\]{}"\n\r\t]/.test(value)
    || CONTROL_CHAR_TEST.test(value)
    || /^(true|false|null|yes|no|on|off|~)$/i.test(value)
    || /^[-+.\d][\d.:eE+\-_ T]*$/.test(value) // number- or date-shaped: keep it a string
    || /^[-+]?(0x[0-9a-f]+|0o[0-7]+|0b[01]+|\.(inf|nan))$/i.test(value);
  // JSON leaves DEL and C1 raw; YAML forbids them unescaped in a stream (independent review, #5).
  return needsQuote ? JSON.stringify(value).replace(/[\x7f-\x9f]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`) : value;
}

/** C0 (except tab/LF/CR), DEL, C1 — YAML's non-printable set. */
const CONTROL_CHAR_TEST = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/;
const CONTROL_CHARS = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g;
const LONE_SURROGATES = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g;

/** Text bound for frontmatter: no control characters, no lone surrogates. */
function cleanMetaText(value: string): string {
  return value.replace(CONTROL_CHARS, "").replace(LONE_SURROGATES, "");
}

/** Cut to `max` UTF-16 units without splitting a surrogate pair. Unit-based on purpose: a title cut
 * this way matches every title the v0.1 writer already cut at 80 units, so re-captures still find it. */
function truncateUnits(value: string, max: number): string {
  const cut = value.slice(0, max);
  return /[\ud800-\udbff]$/.test(cut) ? cut.slice(0, -1) : cut;
}

/** An ISO instant for a flow mapping: plain when it only has instant characters, quoted otherwise. */
function yamlInstant(value: string): string {
  return /^[0-9T:.+\-Z]+$/.test(value) ? value : JSON.stringify(value);
}

/**
 * Inverse of yamlScalar: a value that is exactly one JSON string (what yamlScalar writes) is unquoted;
 * anything else is returned as-is. Deliberately narrow — the v0.1 writer emitted titles raw, so a
 * title like `"a" and "b"` or `'single'` was literal text, and reading it as YAML quoting would change
 * what existing notes mean and make a re-capture miss its own file (independent review, #4).
 */
function unquoteYamlScalar(value: string): string {
  const t = value.trim();
  if (t.length >= 2 && t.startsWith("\"") && t.endsWith("\"")) {
    try {
      const parsed: unknown = JSON.parse(t);
      if (typeof parsed === "string") return parsed;
    } catch {
      // Not one JSON string — literal text.
    }
  }
  return t;
}

/** Split flow-collection items on top-level commas, respecting quotes and nested `{}`/`[]`. */
function splitFlowItems(inner: string): string[] {
  const items: string[] = [];
  let current = "";
  let depth = 0;
  let quote: string | undefined;
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i];
    if (quote) {
      current += ch;
      if (ch === "\\" && quote === "\"" && i + 1 < inner.length) { current += inner[i + 1]; i += 1; continue; }
      if (ch === quote) quote = undefined;
      continue;
    }
    // A quote opens a quoted scalar only where a scalar starts (item start, after `:`/`[`/`{`) —
    // never mid-word: `[don't, cache]` is two plain tags (independent review, #1).
    const prev = current.trimEnd().slice(-1);
    if ((ch === "\"" || ch === "'") && (prev === "" || prev === ":" || prev === "[" || prev === "{")) { quote = ch; current += ch; continue; }
    if (ch === "{" || ch === "[") depth += 1;
    if (ch === "}" || ch === "]") depth -= 1;
    if (ch === "," && depth === 0) { items.push(current.trim()); current = ""; continue; }
    current += ch;
  }
  if (current.trim()) items.push(current.trim());
  return items.filter(Boolean);
}

/** `[a, "b: c"]` → raw items (still quoted). A bare value is treated as a one-item list. */
function parseFlowSequence(value: string): string[] {
  const t = value.trim();
  return splitFlowItems(t.startsWith("[") && t.endsWith("]") ? t.slice(1, -1) : t);
}

/** `{ by: human:x, at: 2026-… }` → Map of unquoted values. Anything else → empty Map. */
function parseFlowMapping(value: string): Map<string, string> {
  const t = value.trim();
  const out = new Map<string, string>();
  if (!t.startsWith("{") || !t.endsWith("}")) return out;
  for (const item of splitFlowItems(t.slice(1, -1))) {
    const colon = item.indexOf(":");
    if (colon > 0) out.set(item.slice(0, colon).trim(), unquoteYamlScalar(item.slice(colon + 1)));
  }
  return out;
}

function actorFor(source: BrainNote["source"]): string {
  return source === "user" ? HUMAN_ACTOR : PRODUCER_ACTOR;
}

const SOURCE_ID_RE = /^[\w.-]{1,120}$/;

/** Keep only entries this store can write back safely, dedupe by id (first wins), bound the list. */
function mergeSources(existing: BrainSource[] | undefined, incoming: BrainSource[] | undefined): BrainSource[] | undefined {
  const seen = new Set<string>();
  const merged: BrainSource[] = [];
  for (const source of [...(existing ?? []), ...(incoming ?? [])]) {
    const id = source.id?.trim();
    const resource = source.resource?.trim();
    if (!id || !resource || !SOURCE_ID_RE.test(id) || /\s/.test(resource) || resource.length > 500 || seen.has(id)) continue;
    seen.add(id);
    merged.push({ id, resource });
  }
  return merged.length > 0 ? merged.slice(-MAX_NOTE_SOURCES) : undefined;
}

function parseSources(value: string | undefined): BrainSource[] | undefined {
  if (!value) return undefined;
  const sources = parseFlowSequence(value)
    .map((item) => parseFlowMapping(item))
    .map((m) => ({ id: m.get("id") ?? "", resource: m.get("resource") ?? "" }))
    .filter((s) => s.id && s.resource);
  return sources.length > 0 ? sources : undefined;
}

function renderSources(sources: BrainSource[]): string {
  return `sources: [${sources.map((s) => `{ id: ${yamlScalar(s.id)}, resource: ${yamlScalar(s.resource)} }`).join(", ")}]`;
}

function renderNote(note: BrainNote): string {
  return [
    "---",
    `type: ${note.type}`,
    `title: ${yamlScalar(note.title)}`,
    ...(note.description ? [`description: ${yamlScalar(note.description)}`] : []),
    `tags: [${note.tags.map(yamlScalar).join(", ")}]`,
    `generated: { by: ${yamlScalar(note.generatedBy ?? actorFor(note.source))}, at: ${yamlInstant(note.updatedAt)} }`,
    ...(note.sources && note.sources.length > 0 ? [renderSources(note.sources)] : []),
    `id: ${note.id}`,
    `source: ${note.source}`,
    `createdAt: ${note.createdAt}`,
    `updatedAt: ${note.updatedAt}`,
    "---",
    "",
    note.body,
    "",
  ].join("\n");
}

/**
 * Port one file's frontmatter from v0.1 to v0.2 by editing a single line (see migrateToOkfV02).
 * Returns undefined when the file has no readable frontmatter block (caller skips it), the input
 * unchanged when there is nothing to port, else the ported text. Line endings and every byte outside
 * that one line are preserved.
 */
/**
 * What the v0.2 port would do to a file with these frontmatter keys. One rule for `migrateToOkfV02`
 * and `validateConformance.legacyV01`, so the count validate reports is the count migrate ports
 * (independent review, #10).
 *   - "none":    no `timestamp`; or `generated` is present but has no `by` (malformed — rewriting it
 *                would drop the only date; validate reports it for a person to fix, review #2); or a
 *                non-raw note with no `source` — this store always wrote `source`, so such a note was
 *                hand-authored elsewhere and stamping a machine actor on it would break §7 (review #6).
 *   - "drop":    already has a valid `generated`; only the superseded `timestamp` line goes.
 *   - "replace": `timestamp` → `generated: { by, at }`.
 */
function v02PortPlan(meta: Map<string, string>): "none" | "drop" | "replace" {
  if (!meta.has("timestamp")) return "none";
  if (meta.has("generated")) return parseFlowMapping(meta.get("generated") ?? "").get("by") ? "drop" : "none";
  if (!unquoteYamlScalar(meta.get("timestamp") ?? "")) return "none"; // no date to carry over
  const isRaw = unquoteYamlScalar(meta.get("type") ?? "") === "raw";
  return isRaw || meta.has("source") ? "replace" : "none";
}

/**
 * Replace `file` with `next` only if it still holds `expected` — what the caller read. The check runs
 * after the temp file is written, right before the rename, so a capture / compiled-flag write that
 * lands while a port is in flight is kept and the file is simply ported on a later run. Returns true
 * when replaced. Never leaves the temp file behind.
 */
export async function replaceIfUnchanged(file: string, expected: string, next: string): Promise<boolean> {
  const temp = `${file}.okf02-tmp`;
  try {
    await writeFile(temp, next, "utf8");
    const current = await readFile(file, "utf8").catch(() => undefined);
    if (current !== expected) {
      await unlink(temp).catch(() => undefined);
      return false;
    }
    await rename(temp, file);
    return true;
  } catch {
    await unlink(temp).catch(() => undefined);
    return false;
  }
}

function portFrontmatterToV02(original: string): string | undefined {
  const block = original.match(/^---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/);
  const meta = readFrontmatterMap(original);
  if (!block || !meta) return undefined;
  const fmRaw = block[1];
  const plan = v02PortPlan(meta);
  if (plan === "none") return original;
  const fmStart = block[0].indexOf("\n") + 1;
  let next: string;
  if (plan === "drop") {
    // Already v0.2 — drop the superseded line (and exactly one line break with it).
    next = /^timestamp:[^\r\n]*\r?\n/m.test(fmRaw)
      ? fmRaw.replace(/^timestamp:[^\r\n]*\r?\n/m, "")
      : fmRaw.replace(/\r?\n?^timestamp:[^\r\n]*$/m, "");
  } else {
    const at = unquoteYamlScalar(meta.get("timestamp") ?? "");
    const by = unquoteYamlScalar(meta.get("source") ?? "") === "user" ? HUMAN_ACTOR : LEGACY_ACTOR;
    next = fmRaw.replace(/^timestamp:[^\r\n]*/m, `generated: { by: ${by}, at: ${yamlInstant(at)} }`);
  }
  return original.slice(0, fmStart) + next + original.slice(fmStart + fmRaw.length);
}

function renderRawNote(raw: BrainRawNote): string {
  const sections = [raw.question ? `## Question\n\n${raw.question}` : "", `## Answer\n\n${raw.answer}`].filter(Boolean);
  return [
    "---",
    "type: raw",
    `id: ${raw.id}`,
    `sessionId: ${raw.sessionId}`,
    // A v0.1 raw note re-rendered before it was ported (e.g. marked compiled) must not claim today's
    // version produced it.
    `generated: { by: ${yamlScalar(raw.generatedBy ?? LEGACY_ACTOR)}, at: ${yamlInstant(raw.createdAt)} }`,
    `createdAt: ${raw.createdAt}`,
    `compiled: ${raw.compiled}`,
    `compileAttempts: ${raw.compileAttempts}`,
    ...(raw.compileSkipped ? [`compileSkipped: true`] : []),
    "---",
    "",
    sections.join("\n\n"),
    "",
  ].join("\n");
}

/** Parse a raw note file. Returns undefined when the frontmatter is missing/invalid. Tolerates
 * pre-Plan-90 raw files (no `type` field, `wikified` instead of `compiled`). */
export function parseRawNote(source: string, file: string): BrainRawNote | undefined {
  const content = normalizeEol(source);
  const meta = readFrontmatterMap(content);
  if (!meta) return undefined;
  const id = meta.get("id");
  if (!id) return undefined;
  const match = content.match(FRONTMATTER_RE);
  const { question, answer } = splitRawBody(content.slice(match ? match[0].length : 0));
  const compiledFlag = meta.get("compiled") ?? meta.get("wikified") ?? "false";
  const attemptsRaw = parseInt(meta.get("compileAttempts") ?? "0", 10);
  const generated = parseFlowMapping(meta.get("generated") ?? "");
  return {
    id,
    sessionId: meta.get("sessionId") || "unknown",
    // v0.2 `generated.at`, then the v0.1 `timestamp` it superseded (§13 consumers MAY fall back).
    createdAt: meta.get("createdAt") ?? generated.get("at") ?? meta.get("timestamp") ?? "",
    generatedBy: generated.get("by") || undefined,
    compiled: compiledFlag.toLowerCase() === "true",
    question,
    answer,
    // Tolerate pre-Plan-108 raw files (no compileAttempts field) by defaulting to 0.
    compileAttempts: Number.isFinite(attemptsRaw) ? attemptsRaw : 0,
    compileSkipped: (meta.get("compileSkipped") ?? "false").toLowerCase() === "true",
    file,
  };
}

/** Split a raw note body into its Question/Answer sections. */
function splitRawBody(body: string): { question: string; answer: string } {
  const answerIdx = body.search(/^##\s*Answer\s*$/m);
  if (answerIdx < 0) return { question: "", answer: body.trim() };
  const question = body.slice(0, answerIdx).replace(/^##\s*Question\s*$/m, "").trim();
  const answer = body.slice(answerIdx).replace(/^##\s*Answer\s*$/m, "").trim();
  return { question, answer };
}

/**
 * Resolve the embedder for a brain config: a remote embedder (with API key) when configured,
 * otherwise the offline local embedder. Mirrors createBrainEmbedder's selection but resolves the key.
 */
export async function resolveBrainEmbedder(
  brain: Pick<SecondBrainSettings, "embedding">,
  secrets?: Pick<ApiKeyStore, "getApiKey">,
): Promise<BrainEmbedder> {
  const emb = brain.embedding;
  if (emb?.mode === "remote" && emb.endpoint && emb.model) {
    const apiKey = emb.apiKeyRef && secrets ? await secrets.getApiKey(emb.apiKeyRef).catch(() => undefined) : undefined;
    return createBrainEmbedder(emb, apiKey ?? undefined);
  }
  return createBrainEmbedder(emb);
}

/** Parse an OKF concept/entity/summary note file. Returns undefined when the frontmatter is missing
 * or lacks the fields this store needs. Tolerates pre-Plan-90 notes with no `type` field by defaulting
 * to the directory's expected type (passed by the caller). */
export function parseNote(source: string, file: string, fallbackType: BrainNoteType = "concept"): BrainNote | undefined {
  const raw = normalizeEol(source);
  const meta = readFrontmatterMap(raw);
  if (!meta) return undefined;
  const title = unquoteYamlScalar(meta.get("title") ?? "");
  if (!title) return undefined;
  const tags = parseFlowSequence(meta.get("tags") ?? "[]").map(unquoteYamlScalar).filter(Boolean);
  const noteSource = (unquoteYamlScalar(meta.get("source") ?? "") || "session") as BrainNote["source"];
  const type = (unquoteYamlScalar(meta.get("type") ?? "") || fallbackType) as BrainNoteType;
  const generated = parseFlowMapping(meta.get("generated") ?? "");
  const match = raw.match(FRONTMATTER_RE);
  return {
    id: meta.get("id") ?? "",
    type,
    title,
    description: unquoteYamlScalar(meta.get("description") ?? "") || undefined,
    tags,
    source: noteSource,
    createdAt: meta.get("createdAt") ?? "",
    // `updatedAt` (this store's extension key), then v0.2 `generated.at`, then the v0.1 `timestamp`.
    updatedAt: meta.get("updatedAt") ?? generated.get("at") ?? meta.get("timestamp") ?? meta.get("createdAt") ?? "",
    body: raw.slice(match ? match[0].length : 0).trim(),
    file,
    generatedBy: generated.get("by") || undefined,
    sources: parseSources(meta.get("sources")),
  };
}

/** Pre-Plan-90 note shape (Plan 13): id/title/tags/source/createdAt/updatedAt, no `type`/`description`. */
function parseLegacyNote(text: string): { title: string; tags: string[]; source: BrainNote["source"]; createdAt: string; updatedAt: string; body: string } | undefined {
  const raw = normalizeEol(text);
  const meta = readFrontmatterMap(raw);
  if (!meta) return undefined;
  const title = unquoteYamlScalar(meta.get("title") ?? "");
  if (!title) return undefined;
  const tagsRaw = meta.get("tags") ?? "[]";
  const tags = tagsRaw.replace(/^\[|\]$/g, "").split(",").map((t) => t.trim()).filter(Boolean);
  const source = (meta.get("source") ?? "session") as BrainNote["source"];
  const match = raw.match(FRONTMATTER_RE);
  return {
    title,
    tags,
    source,
    createdAt: meta.get("createdAt") ?? "",
    updatedAt: meta.get("updatedAt") ?? meta.get("createdAt") ?? "",
    body: raw.slice(match ? match[0].length : 0).trim(),
  };
}
