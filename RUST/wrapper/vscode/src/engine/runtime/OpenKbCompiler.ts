import { mkdir, open, readFile, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { activeProfile, type ConnectSettings } from "../../config/schema.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import type { ChatMessage, ILLMProvider } from "../../providers/types.js";
import { ProviderFactory } from "../../providers/ProviderFactory.js";
import { MAX_RAW_COMPILE_ATTEMPTS, OkfVaultStore, resolveBrainEmbedder, resolveBrainPath, type BrainNote, type BrainRawFilter, type BrainRawNote } from "./OkfVaultStore.js";
import { NotificationStore } from "./NotificationStore.js";
import { safeDiagnosticWrite } from "./StreamWriteDeadline.js";

/**
 * Plan 90 — OpenKB-style compiler: session-end batch that turns pending RAW notes (verbatim Q&A) into
 * OKF concept/entity pages, cross-referencing (updating) an existing concept of the same title instead
 * of always creating a new one — mirroring OpenKB's "reads existing concept/entity pages, creates or
 * updates with cross-document synthesis". Runs with its own provider (built from settings via
 * ProviderFactory) because lifecycle hooks have no provider access. Best-effort and idempotent: each
 * raw note carries a `compiled` flag, so a failed/aborted batch is simply retried by the next trigger
 * (new session, sessionStart catch-up, CLI session end, or `/brain compile`).
 */
const COMPILE_TIMEOUT_MS = 60000;
const COMPILE_INPUT_CAP = 12000;
// P2 (carried forward): cap one batch so a large backlog never runs an unbounded background sequence
// (each entry is a ~60s LLM call). Leftover stays pending (compiled=false) for the next trigger.
const MAX_COMPILE_PER_BATCH = 20;
// P1 (carried forward): single-flight per vault path — VSIX fires compilePending on every sessionStart
// (+resetChat/dispose), so without this two concurrent batches could double-compile the same raw note.
const inFlightByPath = new Map<string, Promise<OpenKbCompileResult>>();

const COMPILE_SYSTEM_PROMPT = [
  "You compile a raw question+answer transcript into a personal OKF (Open Knowledge Format) knowledge base page.",
  "Output GitHub-flavored markdown only, with no preamble, using this exact structure:",
  "1) one `# Title` line — a short noun-phrase topic;",
  "2) one `> ` blockquote line — a single-sentence description;",
  "3) a 2-4 sentence summary paragraph of the durable conclusion;",
  "4) a `## 핵심 개념` bullet list of the key facts and decisions;",
  "5) a `## 관련 개념` bullet list of related topic NAMES ONLY (plain words, no links — the caller resolves real links);",
  "6) OPTIONAL `## 참여 항목` bullet list of any people/organizations/places/products explicitly named — omit if none.",
  "7) OPTIONAL, ONLY IF you named entities in section 6: a final fenced ```json block of the form",
  '   {\"entities\":[{\"name\":\"X\",\"aliases\":[\"...\"],\"tags\":[\"...\"]}]} — aliases are other names for the',
  "   same entity, tags are 1-3 short category words. Omit the whole block if unsure; the `## 참여 항목` list is the fallback.",
  "Capture reusable knowledge; omit chit-chat, apologies, and transient details.",
].join("\n");

export interface OpenKbCompileResult {
  /** Raw notes successfully compiled into concept/entity pages this run. */
  built: number;
  /** Raw notes still pending after this run (failures left for a later trigger). */
  pending: number;
  /** Contradictions flagged this run (existing concept vs. newly compiled content). */
  contradictions: number;
  /** Plan 108 (P2-1): raw notes force-marked compiled+skipped this run after MAX_RAW_COMPILE_ATTEMPTS
   * consecutive failures — distinct from `built` (never produced a page) and from `pending` (no longer
   * retried). */
  skipped: number;
  /** Plan 110/111 (B-5, P2-2): true when this call did not run its own batch but joined an already
   * in-flight batch for the same vault (single-flight coalesce). Lets a manual `/brain compile` tell the
   * user "a compile is already running" instead of looking like it silently did nothing. */
  coalesced?: boolean;
}

/** Plan 110/111 (B-1): why the most recent compile attempt did (or did not) run — surfaced via
 * `/brain status` so a VSIX user, who never sees stderr, can tell "compile is off", "no provider/secret
 * configured", "nothing was pending", or "it actually ran" apart, instead of every non-outcome looking
 * identical to "the process never executed". */
export type CompileDiagnosticOutcome = "disabled" | "no-pending" | "provider-unavailable" | "no-secrets" | "completed";

export interface CompileDiagnostic {
  at: string;
  outcome: CompileDiagnosticOutcome;
  pendingBefore: number;
  built: number;
  pendingAfter: number;
  skipped: number;
}

function diagnosticPath(brain: ConnectSettings["secondBrain"]): string {
  return path.join(resolveBrainPath(brain), ".compile-diagnostic.json");
}

async function writeCompileDiagnostic(brain: ConnectSettings["secondBrain"], diag: CompileDiagnostic): Promise<void> {
  try {
    const target = diagnosticPath(brain);
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, JSON.stringify(diag, null, 2), "utf8");
  } catch { /* best-effort — diagnostics must never break compilation */ }
}

/** Read back the last compile attempt's diagnostic, if any was ever recorded. */
export async function readCompileDiagnostic(brain: ConnectSettings["secondBrain"]): Promise<CompileDiagnostic | undefined> {
  try {
    const raw = await readFile(diagnosticPath(brain), "utf8");
    return JSON.parse(raw) as CompileDiagnostic;
  } catch {
    return undefined;
  }
}

export class OpenKbCompiler {
  constructor(
    private readonly settings: ConnectSettings,
    private readonly secrets?: ApiKeyStore,
    /** Inject a provider directly (tests); when set, ProviderFactory is not used. */
    private readonly providerOverride?: ILLMProvider,
    /** When set, a batch that compiles >=1 page records a notification here so VSIX users (who never
     * see stderr) can see that background compilation happened. */
    private readonly workspaceRoot?: string,
  ) {}

  /**
   * Compile pending raw notes. `filter.sessionId` limits to one session (CLI session end);
   * `filter.excludeSessionId` processes every session except the given one; `filter.olderThan` (Plan
   * 110/111 B-2) includes only raw notes captured before the given ISO timestamp. No filter -> all
   * pending (sessionStart/dispose/resetChat triggers, manual `/brain compile`).
   */
  async compilePending(filter?: BrainRawFilter, opts?: { limit?: number }): Promise<OpenKbCompileResult> {
    const brain = this.settings.secondBrain;
    if (!brain.enabled) return { built: 0, pending: 0, contradictions: 0, skipped: 0 };
    if (brain.compile?.enabled === false) {
      await writeCompileDiagnostic(brain, { at: new Date().toISOString(), outcome: "disabled", pendingBefore: 0, built: 0, pendingAfter: 0, skipped: 0 });
      return { built: 0, pending: 0, contradictions: 0, skipped: 0 };
    }
    const key = resolveBrainPath(brain);
    const running = inFlightByPath.get(key);
    // Plan 110/111 (B-5, P2-2): a second trigger while a batch is running joins it instead of starting
    // a duplicate, but flag the result so a manual caller can say "already running" rather than looking
    // like the click did nothing.
    if (running) return running.then((r) => ({ ...r, coalesced: true }));
    const job = this.runBatch(brain, filter, opts).finally(() => inFlightByPath.delete(key));
    inFlightByPath.set(key, job);
    return job;
  }

  private async runBatch(
    brain: ConnectSettings["secondBrain"],
    filter?: BrainRawFilter,
    opts?: { limit?: number },
  ): Promise<OpenKbCompileResult> {
    const embedder = await resolveBrainEmbedder(brain, this.secrets).catch(() => undefined);
    const store = new OkfVaultStore(brain, embedder);
    const pending = await store.listPendingRaw(filter).catch(() => [] as Awaited<ReturnType<OkfVaultStore["listPendingRaw"]>>);
    if (pending.length === 0) {
      await writeCompileDiagnostic(brain, { at: new Date().toISOString(), outcome: "no-pending", pendingBefore: 0, built: 0, pendingAfter: 0, skipped: 0 });
      return { built: 0, pending: 0, contradictions: 0, skipped: 0 };
    }

    let provider: ILLMProvider;
    if (this.providerOverride) provider = this.providerOverride;
    else if (this.secrets) {
      try {
        // Plan 110/111 (B-3): secondBrain.compile.model existed in settings but was never applied here —
        // the compiler always used the active profile's own (interactive) model.
        const compilerSettings = brain.compile?.model ? withCompilerModelOverride(this.settings, brain.compile.model) : this.settings;
        provider = await ProviderFactory.create(compilerSettings, this.secrets);
      } catch (err) {
        safeDiagnosticWrite(process.stderr, `[brain] compile: provider unavailable, ${pending.length} left pending: ${errText(err)}\n`);
        await writeCompileDiagnostic(brain, { at: new Date().toISOString(), outcome: "provider-unavailable", pendingBefore: pending.length, built: 0, pendingAfter: pending.length, skipped: 0 });
        if (this.workspaceRoot) {
          await new NotificationStore(this.workspaceRoot)
            .record("background-task-complete", `Second Brain: compile skipped — provider unavailable (${errText(err)}). ${pending.length} note(s) still pending.`, ["brain-compile"])
            .catch(() => undefined);
        }
        return { built: 0, pending: pending.length, contradictions: 0, skipped: 0 }; // provider unavailable -> retry on a later trigger
      }
    } else {
      safeDiagnosticWrite(process.stderr,
        `[brain] compile: no secret store available — ${pending.length} raw note(s) left pending.` +
          ` Provide an API key or configure a local provider to enable compilation.\n`,
      );
      await writeCompileDiagnostic(brain, { at: new Date().toISOString(), outcome: "no-secrets", pendingBefore: pending.length, built: 0, pendingAfter: pending.length, skipped: 0 });
      if (this.workspaceRoot) {
        await new NotificationStore(this.workspaceRoot)
          .record("background-task-complete", `Second Brain: compile skipped — no secret store available. ${pending.length} note(s) still pending.`, ["brain-compile"])
          .catch(() => undefined);
      }
      return { built: 0, pending: pending.length, contradictions: 0, skipped: 0 };
    }

    const limit = Math.max(1, Math.min(opts?.limit ?? pending.length, MAX_COMPILE_PER_BATCH));
    const batch = pending.slice(0, limit);
    safeDiagnosticWrite(process.stderr, `[brain] compile start: ${batch.length}/${pending.length} pending\n`);
    let built = 0;
    let skipped = 0;
    let contradictions = 0;
    const logEntries: string[] = [];
    let claimedElsewhere = 0;
    for (const raw of batch) {
      const claim = await claimRawNote(brain, raw.id);
      if (!claim) { claimedElsewhere += 1; continue; }
      try {
        // 줄을 서는 사이 다른 프로세스가 이미 끝냈으면 다시 만들지 않는다.
        if (!(await store.listPendingRaw().catch(() => [] as BrainRawNote[])).some((item) => item.id === raw.id)) continue;
        const result = await this.compileOne(provider, store, raw, brain);
        if (!result) {
          // Plan 108 (P2-1): record the failed attempt; after MAX_RAW_COMPILE_ATTEMPTS the note is
          // force-marked compiled+skipped so a persistently-failing note stops costing a ~60s LLM call
          // on every future trigger.
          const attempts = await store.recordRawCompileAttempt(raw.id);
          const gaveUp = attempts >= MAX_RAW_COMPILE_ATTEMPTS;
          if (gaveUp) skipped += 1;
          safeDiagnosticWrite(process.stderr,
            `[brain] compile: empty result for raw ${raw.id} (timeout or blank response), attempt ${attempts}/${MAX_RAW_COMPILE_ATTEMPTS}` +
              `${gaveUp ? " — giving up, marked compiled+skipped" : " — will retry on next trigger"}\n`,
          );
          continue;
        }
        logEntries.push(...result.logLines);
        if (result.contradiction) contradictions += 1;
        await store.markRawCompiled(raw.id);
        built += 1;
      } catch (err) {
        const attempts = await store.recordRawCompileAttempt(raw.id).catch(() => -1);
        if (attempts >= MAX_RAW_COMPILE_ATTEMPTS) skipped += 1;
        safeDiagnosticWrite(process.stderr, `[brain] compile failed for ${raw.id}: ${errText(err)}\n`);
      } finally {
        await claim.release();
      }
    }
    if (claimedElsewhere > 0) safeDiagnosticWrite(process.stderr, `[brain] compile: ${claimedElsewhere} note(s) skipped — another CONNECT-Code process is compiling them\n`);
    if (logEntries.length > 0) await store.appendLog(logEntries).catch(() => undefined);
    const remaining = pending.length - built - skipped;
    safeDiagnosticWrite(process.stderr, `[brain] compile done: built ${built}, pending ${remaining}, skipped ${skipped}, contradictions ${contradictions}\n`);
    await writeCompileDiagnostic(brain, { at: new Date().toISOString(), outcome: "completed", pendingBefore: pending.length, built, pendingAfter: remaining, skipped });
    if ((built > 0 || skipped > 0) && this.workspaceRoot) {
      await new NotificationStore(this.workspaceRoot)
        .record(
          "background-task-complete",
          `Second Brain: compiled ${built} note(s), ${remaining} still pending${skipped > 0 ? `, ${skipped} gave up after repeated failures` : ""}.`,
          ["brain-compile"],
        )
        .catch(() => undefined);
    }
    return { built, pending: remaining, contradictions, skipped };
  }

  /**
   * Compile one raw note into a concept page (and optional entity pages). Cross-document synthesis:
   * an existing concept with the same title is UPDATED (via store.capture, which overwrites by slug)
   * rather than duplicated — mirroring OpenKB's "creates or updates concepts with cross-document
   * synthesis". A lightweight heuristic flags a likely contradiction between the existing page and the
   * newly compiled content into log.md (not a full NLI model — conservative, few false positives).
   *
   * Plan 108 (P2-2): the first generation pass (below) doesn't know the target title yet, so it can't
   * be given the existing page up front. When that pass's title DOES collide with an existing concept,
   * a second pass re-generates WITH the existing body in the prompt so the stored result is an actual
   * merge/update, not a blind overwrite — the extra LLM call only happens on an actual title collision,
   * not on every compile.
   */
  private async compileOne(
    provider: ILLMProvider,
    store: OkfVaultStore,
    raw: BrainRawNote,
    brain: ConnectSettings["secondBrain"],
  ): Promise<{ logLines: string[]; contradiction: boolean } | undefined> {
    // Plan 110/111 (B-4, P1-1): pull related existing pages into the compile prompt so the model
    // synthesizes across the vault, not just the same-title concept. Lexical search needs no embedder.
    const relatedContext = await this.gatherRelatedContext(store, raw);
    const generated = await this.generatePage(provider, raw.question, raw.answer, undefined, relatedContext);
    if (!generated) return undefined;
    let parsed = parseGeneratedPage(generated);
    const logLines: string[] = [];
    let contradiction = false;

    const existing = (await store.list(500, "concept")).find((n) => n.title.toLowerCase() === parsed.title.toLowerCase());
    if (existing) {
      const synthesized = await this.generatePage(provider, raw.question, raw.answer, existing.body, relatedContext);
      if (synthesized) parsed = parseGeneratedPage(synthesized);
    }
    if (existing && brain.compile?.detectContradictions !== false && looksContradictory(existing.body, parsed.summary)) {
      contradiction = true;
      logLines.push(`possible contradiction: "${parsed.title}" — new content may conflict with the existing concept (${existing.id})`);
    }

    // OKF v0.2 §5.1: every page compiled from this raw note names it as its source (bundle path).
    const sources = [{ id: raw.id, resource: `/raw/${raw.id}` }];
    const note = await store.capture({
      content: buildConceptBody(parsed),
      question: raw.question || undefined,
      title: parsed.title,
      description: parsed.description,
      source: "session",
      type: "concept",
      tags: parsed.relatedTopics.slice(0, 5),
      sources,
    });
    logLines.push(`concept compiled from raw ${raw.id}: [${note.title}](/${note.id})`);

    if (brain.compile?.extractEntities !== false && parsed.entities.length > 0) {
      const existingEntities = await store.list(500, "entity").catch(() => [] as BrainNote[]);
      for (const entity of parsed.entities.slice(0, 5)) {
        // Plan 110/111 (B-4, P1-5): merge into an existing entity of the same name — accumulate aliases
        // and provenance (which concept/raw referenced it) instead of overwriting with a bare one-line
        // stub every compile. Aliases also go into tags so search/retrieval can reach the entity by
        // any of its names.
        const prior = existingEntities.find((n) => n.title.toLowerCase() === entity.name.toLowerCase());
        const merged = buildEntityBody(prior?.body, parsed.title, raw.id, entity.aliases);
        const entityNote = await store
          .capture({ content: merged.body, title: entity.name, source: "session", type: "entity", tags: uniqueCaseInsensitive([...entity.tags, ...merged.aliases]).slice(0, 8), sources })
          .catch(() => undefined);
        if (entityNote) logLines.push(`entity extracted: [${entityNote.title}](/${entityNote.id})`);
      }
    }

    // Plan 110/111 (B-3): the summary layer existed in OkfVaultStore (summariesDir/type:"summary") but
    // OpenKbCompiler never wrote to it — reuse the already-generated 2-4 sentence summary paragraph
    // (no extra LLM call) as a short, standalone summary page for this raw note's topic.
    const summaryText = extractSummaryParagraph(parsed.summary) ?? parsed.description;
    if (summaryText) {
      const summaryNote = await store
        .capture({ content: summaryText, title: parsed.title, description: parsed.description, source: "session", type: "summary", tags: parsed.relatedTopics.slice(0, 5), sources })
        .catch(() => undefined);
      if (summaryNote) logLines.push(`summary compiled from raw ${raw.id}: [${summaryNote.title}](/${summaryNote.id})`);
    }
    return { logLines, contradiction };
  }

  /**
   * One bounded, non-tool LLM call that returns the compiled page markdown, or undefined on
   * failure/timeout. Plan 108 (P2-2): `existingContent`, when passed, asks the model to update/merge
   * with a prior concept page instead of describing the new answer in isolation.
   */
  private async generatePage(provider: ILLMProvider, question: string, answer: string, existingContent?: string, relatedContext?: string): Promise<string | undefined> {
    const trimmed = answer.trim();
    if (!trimmed) return undefined;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), COMPILE_TIMEOUT_MS);
    try {
      const base = existingContent
        ? `Existing concept page for this topic — UPDATE it: merge in the new information below, resolve any contradiction explicitly, and keep prior facts that still hold. Do not just restate the new answer alone.\n\n${existingContent.slice(0, COMPILE_INPUT_CAP)}\n\nNew Question:\n${question || "(none)"}\n\nNew Answer:\n${trimmed.slice(0, COMPILE_INPUT_CAP)}`
        : `Question:\n${question || "(none)"}\n\nAnswer:\n${trimmed.slice(0, COMPILE_INPUT_CAP)}`;
      // Plan 110/111 (B-4, P1-1): related existing pages, for cross-document synthesis. Reference them
      // where relevant; do not copy or duplicate them into this page.
      const userContent = relatedContext
        ? `${base}\n\nRelated existing knowledge already in the vault (synthesize across these where relevant; do not duplicate them):\n${relatedContext.slice(0, COMPILE_INPUT_CAP)}`
        : base;
      const messages: ChatMessage[] = [
        { role: "system", content: COMPILE_SYSTEM_PROMPT },
        { role: "user", content: userContent },
      ];
      let out = "";
      for await (const event of provider.stream({ messages, abortSignal: controller.signal })) {
        if (event.type === "text-delta") out += event.text;
      }
      const result = out.trim();
      return result.length > 0 ? result : undefined;
    } catch {
      return undefined;
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * Plan 110/111 (B-4, P1-1): find existing concept/entity/summary pages related to this raw note via
   * lexical search (no embedder required) and render a compact "title — description" list for the
   * compile prompt. Bounded to a few short lines so it stays well under COMPILE_INPUT_CAP.
   */
  private async gatherRelatedContext(store: OkfVaultStore, raw: BrainRawNote): Promise<string | undefined> {
    const query = `${raw.question} ${raw.answer}`.trim().slice(0, 500);
    if (!query) return undefined;
    const hits = await store.search(query, 4).catch(() => []);
    if (hits.length === 0) return undefined;
    const lines = hits.map((h) => `- ${h.note.title}${h.note.description ? `: ${h.note.description}` : ""}`);
    return lines.join("\n");
  }
}

function errText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Plan 110/111 (B-3): clone settings with the active profile's model swapped for the compiler-specific
 * override, mirroring SidebarChatProvider's own per-message model-override pattern. */
function withCompilerModelOverride(settings: ConnectSettings, model: string): ConnectSettings {
  const clean = model.trim();
  if (!clean) return settings;
  const active = activeProfile(settings);
  return { ...settings, profiles: settings.profiles.map((profile) => (profile.id === active.id ? { ...profile, model: clean } : profile)) };
}

/** Plan 110/111 (B-4, P1-5): a named entity plus the richer metadata the compiler now records —
 * aliases and category tags, sourced from the optional JSON block (P1-4) or empty for the markdown
 * fallback. `provenance` (the raw note id) is filled in by the compiler, not the parser. */
export interface CompiledEntity {
  name: string;
  aliases: string[];
  tags: string[];
}

interface GeneratedPage {
  title: string;
  description?: string;
  /** Full generated markdown (title/description lines included) — used for the contradiction heuristic. */
  summary: string;
  relatedTopics: string[];
  entities: CompiledEntity[];
}

function parseGeneratedPage(markdown: string): GeneratedPage {
  const titleMatch = markdown.match(/^#\s+(.+)$/m);
  const title = titleMatch ? titleMatch[1].trim() : "Untitled";
  const descMatch = markdown.match(/^>\s+(.+)$/m);
  const description = descMatch ? descMatch[1].trim().slice(0, 300) : undefined;
  const relatedTopics = extractBulletSection(markdown, /^##\s*관련\s*개념\s*$/m);
  const entities = parseEntities(markdown);
  return { title, description, summary: markdown, relatedTopics, entities };
}

/** Plan 110/111 (B-4, P1-4/P1-5): prefer the structured `entities` JSON block when the model emitted a
 * valid one (richer aliases/tags); otherwise fall back to the plain `## 참여 항목` markdown bullets so a
 * weak local model that ignores the JSON instruction still yields entities. */
function parseEntities(markdown: string): CompiledEntity[] {
  const structured = parseEntitiesJsonBlock(markdown);
  if (structured.length > 0) return structured;
  return extractBulletSection(markdown, /^##\s*참여\s*항목\s*$/m).map((name) => ({ name, aliases: [], tags: [] }));
}

function parseEntitiesJsonBlock(markdown: string): CompiledEntity[] {
  const fence = markdown.match(/```json\s*([\s\S]*?)```/i);
  if (!fence) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(fence[1].trim());
  } catch {
    return [];
  }
  const rawEntities = (parsed as { entities?: unknown })?.entities;
  if (!Array.isArray(rawEntities)) return [];
  const out: CompiledEntity[] = [];
  for (const item of rawEntities) {
    if (!item || typeof item !== "object") continue;
    const record = item as Record<string, unknown>;
    const name = typeof record.name === "string" ? record.name.replace(/[#*`[\]]/g, "").trim() : "";
    if (!name || name.split(/\s+/).length > 6) continue;
    const aliases = Array.isArray(record.aliases) ? record.aliases.filter((a): a is string => typeof a === "string").map((a) => a.trim()).filter(Boolean).slice(0, 8) : [];
    const tags = Array.isArray(record.tags) ? record.tags.filter((t): t is string => typeof t === "string").map((t) => t.trim()).filter(Boolean).slice(0, 5) : [];
    out.push({ name, aliases, tags });
    if (out.length >= 5) break;
  }
  return out;
}

/** Plan 110/111 (B-3): extract section 3 of the compile prompt's structure — the 2-4 sentence summary
 * paragraph between the `> description` blockquote line and the first `##` heading (핵심 개념). */
function extractSummaryParagraph(markdown: string): string | undefined {
  const descMatch = markdown.match(/^>\s+.+$/m);
  const afterDesc = descMatch ? markdown.slice(markdown.indexOf(descMatch[0]) + descMatch[0].length) : markdown;
  const headingAt = afterDesc.search(/^##\s+/m);
  const paragraph = (headingAt >= 0 ? afterDesc.slice(0, headingAt) : afterDesc).trim();
  return paragraph.length > 0 ? paragraph : undefined;
}

/**
 * Plan 110/111 (B-4, P1-5): render an entity page body that accumulates across compiles — union prior
 * aliases with the newly extracted ones and append this concept+raw as a provenance entry, keeping prior
 * provenance. `existingBody`, when present, is the previously stored entity note's full body (from which
 * the prior `## 별칭`/`## 출처` sections are re-parsed); the vault's own `## 관련 개념` links section is a
 * different heading and is left untouched.
 */
export function buildEntityBody(existingBody: string | undefined, conceptTitle: string, rawId: string, newAliases: string[]): { body: string; aliases: string[] } {
  const priorAliases = existingBody ? sectionBullets(existingBody, /^##\s*별칭.*$/m) : [];
  const priorProvenance = existingBody ? sectionBullets(existingBody, /^##\s*출처.*$/m) : [];
  const aliases = uniqueCaseInsensitive([...priorAliases, ...newAliases]);
  const provenance = uniqueCaseInsensitive([`${conceptTitle} (raw ${rawId})`, ...priorProvenance]).slice(0, 20);
  const lines: string[] = ["> Entity referenced by compiled concept pages.", ""];
  if (aliases.length > 0) lines.push("## 별칭 (Aliases)", "", ...aliases.map((a) => `- ${a}`), "");
  lines.push("## 출처 (Provenance)", "", ...provenance.map((p) => `- ${p}`));
  return { body: lines.join("\n").trim(), aliases };
}

/** Parse the bullet items directly under a heading, up to the next `## ` heading. Unlike
 * `extractBulletSection` there is no short-phrase cap — provenance/alias lines can be longer. */
function sectionBullets(markdown: string, headingRe: RegExp): string[] {
  const heading = markdown.match(headingRe);
  if (!heading || heading.index === undefined) return [];
  const rest = markdown.slice(heading.index + heading[0].length);
  const nextHeadingAt = rest.search(/^##\s+/m);
  const section = nextHeadingAt >= 0 ? rest.slice(0, nextHeadingAt) : rest;
  const items: string[] = [];
  for (const line of section.split("\n")) {
    const bullet = line.match(/^\s*[-*]\s+(.+)$/);
    if (bullet) {
      const text = bullet[1].trim();
      if (text) items.push(text);
    }
  }
  return items;
}

/** De-duplicate strings case-insensitively, keeping first-seen casing and order. */
function uniqueCaseInsensitive(values: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const value of values) {
    const key = value.trim().toLowerCase();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(value.trim());
  }
  return out;
}

/** Parse a bullet list under a heading into short (<=4 word) topic/name strings. */
function extractBulletSection(markdown: string, headingRe: RegExp): string[] {
  const heading = markdown.match(headingRe);
  if (!heading || heading.index === undefined) return [];
  const rest = markdown.slice(heading.index + heading[0].length);
  const nextHeadingAt = rest.search(/^##\s+/m);
  const section = nextHeadingAt >= 0 ? rest.slice(0, nextHeadingAt) : rest;
  const items: string[] = [];
  for (const line of section.split("\n")) {
    const bullet = line.match(/^\s*[-*]\s+(.+)$/);
    if (!bullet) continue;
    const topic = bullet[1].replace(/[#*`[\]]/g, "").trim();
    if (topic && topic.split(/\s+/).length <= 4) items.push(topic);
  }
  return items;
}

/** Remove a heading section (used to strip the LLM's raw, unlinked "관련 개념"/"참여 항목" bullets
 * from the stored body — the vault's own related-concepts section, with real links, replaces them). */
function stripSection(markdown: string, headingRe: RegExp): string {
  const heading = markdown.match(headingRe);
  if (!heading || heading.index === undefined) return markdown;
  const rest = markdown.slice(heading.index + heading[0].length);
  const nextHeadingAt = rest.search(/^##\s+/m);
  const afterSection = nextHeadingAt >= 0 ? rest.slice(nextHeadingAt) : "";
  return markdown.slice(0, heading.index) + afterSection;
}

/** Build the stored concept body: strip the title/description lines (capture() re-renders those as
 * frontmatter) and the LLM's raw related/entity bullet sections (data-mined into tags/entity pages,
 * not kept verbatim — the vault appends its own linked "## 관련 개념" section on capture). */
function buildConceptBody(parsed: GeneratedPage): string {
  let body = parsed.summary.replace(/^#\s+.+$/m, "").replace(/^>\s+.+$/m, "");
  body = stripSection(body, /^##\s*관련\s*개념\s*$/m);
  body = stripSection(body, /^##\s*참여\s*항목\s*$/m);
  return body.trim();
}

/**
 * Lightweight contradiction heuristic — NOT an NLI model. Flags when the newly compiled summary
 * contains a negation-shaped phrase AND substantially overlaps in subject matter with an existing
 * concept of the same title (shared distinctive tokens), e.g. existing says "X is required" and new
 * content says "X is no longer required". Intentionally conservative so log.md is never flooded with
 * false positives from an unrelated negation phrase.
 */
function looksContradictory(existingBody: string, newSummary: string): boolean {
  const negationMarkers = /\b(no longer|not required|is not|are not|deprecated|removed|replaced by)\b/i;
  if (!negationMarkers.test(newSummary)) return false;
  const tokensA = new Set(existingBody.toLowerCase().split(/\W+/).filter((t) => t.length >= 4));
  const tokensB = newSummary.toLowerCase().split(/\W+/).filter((t) => t.length >= 4);
  const overlap = tokensB.filter((t) => tokensA.has(t)).length;
  return overlap >= 3;
}

/*
 * 노트 하나의 컴파일 점유 (QA1029 1.7.4 2차 검토 LOW 1).
 *
 * CLI 가 세션 lease 를 놓은 뒤 컴파일하게 되면서(CLI-R-007), 같은 볼트를 두 프로세스(CLI 둘 · CLI 와 VS Code)가 동시에 컴파일할 수
 * 있다. 중복 막기는 프로세스 안의 `inFlightByPath` 뿐이라 같은 노트에 모델 요청이 두 번 가고 같은 페이지를 두 번 쓴다. 볼트의
 * `.compile-claims/<id>.lock` 을 배타 생성(`wx`)으로 잡고, 못 잡으면 그 노트는 건너뛴다(pending 으로 남아 잡은 쪽이 끝낸다).
 * 죽은 프로세스의 점유는 노트 하나의 최대 시간(생성 두 번 × 약 60초)을 넉넉히 넘긴 10분 뒤에 무시한다. 점유 폴더를 만들 수 없으면
 * 그 노트를 건너뛴다 — 볼트에 쓸 수 없으면 컴파일 결과도 쓸 수 없다.
 */
const CLAIM_STALE_MS = 10 * 60_000;

/** @internal 시험이 동시 점유를 직접 겨루게 하려고 export 한다 — 다른 호출자는 `compilePending` 을 쓴다. */
export async function claimRawNote(brain: ConnectSettings["secondBrain"], rawId: string): Promise<{ release: () => Promise<void> } | undefined> {
  const dir = path.join(resolveBrainPath(brain), ".compile-claims");
  const file = path.join(dir, `${rawId.replace(/[^A-Za-z0-9._-]/g, "_")}.lock`);
  const tryOpen = async (): Promise<boolean> => {
    try {
      const handle = await open(file, "wx");
      await handle.write(JSON.stringify({ pid: process.pid, at: Date.now() })).catch(() => undefined);
      await handle.close();
      return true;
    } catch {
      return false;
    }
  };
  try {
    await mkdir(dir, { recursive: true });
  } catch {
    return undefined;
  }
  let claimed = await tryOpen();
  if (!claimed && await isStale(file)) claimed = await takeOverStale(file, tryOpen);
  return claimed ? { release: () => unlink(file).catch(() => undefined) } : undefined;
}

async function isStale(file: string): Promise<boolean> {
  const info = await stat(file).catch(() => undefined);
  return info !== undefined && Date.now() - info.mtimeMs > CLAIM_STALE_MS;
}

/*
 * 죽은 점유를 **한 프로세스만** 가져간다 (최종 검토 LOW · 전체 회귀에서 1/3 로 흔들림).
 *
 * 처음에는 지우고 다시 만들었다 — 같은 낡은 점유를 본 둘이 모두 가질 수 있었다. 다음에는 rename 으로 옮겼는데, 그것도 판정과 행동
 * 사이가 비었다: B 가 낡았다고 본 뒤 A 가 그것을 옮기고 **새 점유**를 만들면, B 의 rename 은 A 의 새 점유를 옮기고 자기 것을 만든다
 * (실측: 8 개 동시 깨기에서 2 개 점유, 약 3 번에 1 번). 그래서 깨기 자체를 표식 파일(`<lock>.takeover`)의 배타 생성으로 한 번에 하나로
 * 줄이고, 표식을 쥔 **뒤에** 다시 낡았는지 본다. 그 사이 누가 새로 잡았으면 낡지 않았으므로 물러난다. 표식을 쥔 쪽이 지운 뒤 `wx` 로
 * 다시 잡는데, 그 틈에 깨기를 거치지 않는 보통 점유가 먼저 잡으면 `wx` 가 실패해 물러난다 — 어느 쪽이든 주인은 하나다.
 * 깨던 프로세스가 표식을 남기고 죽었으면, 그 표식도 같은 10분이 지나면 지운다(그때만 생기는 아주 드문 경합은 남은 위험으로 둔다).
 */
async function takeOverStale(file: string, tryOpen: () => Promise<boolean>): Promise<boolean> {
  const marker = `${file}.takeover`;
  let markerHandle;
  try {
    markerHandle = await open(marker, "wx");
  } catch {
    if (await isStale(marker)) await unlink(marker).catch(() => undefined);
    return false; // 다른 프로세스가 깨는 중 — 이 노트는 건너뛴다
  }
  try {
    await markerHandle.close().catch(() => undefined);
    if (!(await isStale(file))) return false; // 그 사이 누가 새로 잡았다(또는 이미 놓였다 — 다음 기회에)
    await unlink(file).catch(() => undefined);
    return await tryOpen();
  } finally {
    await unlink(marker).catch(() => undefined);
  }
}
