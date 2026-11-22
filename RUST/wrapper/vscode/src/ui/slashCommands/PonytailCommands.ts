/** Log contract: command audit uses SlashCommandRegistry's existing log. No prompts/paths are logged here. */
import { effectivePonytailMode, PONYTAIL_MODES, PONYTAIL_UPSTREAM, ponytailHelp, type PonytailMode } from "../../skills/PonytailAddon.js";
import type { SlashCommandRegistry, SlashCommandResult } from "./SlashCommandRegistry.js";

export function registerPonytailCommands(registry: SlashCommandRegistry): void {
  registry.register({
    name: "ponytail", description: "Ponytail session mode and status; saved default is in Settings.",
    usage: "/ponytail [off|lite|full|ultra|reset]", category: "skill", availability: { vsix: true, cli: true },
    handler: async (args, context): Promise<SlashCommandResult> => {
      const requested = args.trim().toLowerCase();
      if (requested && requested !== "reset" && !PONYTAIL_MODES.includes(requested as PonytailMode)) {
        return { kind: "error", message: "Usage: /ponytail [off|lite|full|ultra|reset]" };
      }
      if (requested) {
        // Save a copy first. A failed write must leave the live session unchanged.
        const next = { ...context.session };
        if (requested === "reset") delete next.ponytailMode;
        else next.ponytailMode = requested as PonytailMode;
        await context.sessions.save(next);
        if (next.ponytailMode === undefined) delete context.session.ponytailMode;
        else context.session.ponytailMode = next.ponytailMode;
        context.session.revision = next.revision;
      }
      const mode = effectivePonytailMode(context.settings, context.session);
      return { kind: "text", text: `Ponytail: ${mode} · ${context.session.ponytailMode === undefined ? "default" : "session"}\n${ponytailHelp()}`, ponytailMode: mode };
    },
  });
  for (const name of ["ponytail-review", "ponytail-audit", "ponytail-debt"]) registry.register({
    name, description: `Run ${name} as one-shot instruction guidance.`, usage: `/${name} [target]`,
    category: "skill", availability: { vsix: true, cli: true },
    // Preserve the user's command. ConversationRuntime inserts non-persistent instructions.
    handler: args => ({ kind: "run", prompt: `/${name}${args.trim() ? ` ${args.trim()}` : ""}` }),
  });
  registry.register({ name: "ponytail-help", description: "Show Connect Ponytail commands.", usage: "/ponytail-help", category: "skill",
    availability: { vsix: true, cli: true }, handler: args => args.trim() ? { kind: "error", message: "Usage: /ponytail-help" } : { kind: "text", text: ponytailHelp() } });
  registry.register({ name: "ponytail-gain", description: "Published benchmark, not this workspace's measured savings.", usage: "/ponytail-gain", category: "skill",
    availability: { vsix: true, cli: true }, handler: args => args.trim() ? { kind: "error", message: "Usage: /ponytail-gain" } : {
      kind: "text", text: `Published Ponytail 5 benchmark (39 tasks × 5 runs, Claude Code / Opus 5.5):\nCode −53% · output tokens −45% · cost −26% · time −41%.\nThese are upstream benchmark results, NOT measurements or guarantees for this workspace or local model.\n${PONYTAIL_UPSTREAM.repository}/blob/${PONYTAIL_UPSTREAM.commit}/benchmarks/results/2026-10-07-agentic.md`,
    } });
}
