/**
 * `/addons` — Claude Code 형식 애드온 관리 (Plan 177 §9 의 슬래시 표면, Plan 178 진단). CLI · VS Code · VS2022 가 같은 코어를 쓴다
 * (VS2022 는 동봉 CLI 를 거친다). 호스트별 구현이 없다.
 *
 *   /addons inspect <폴더> [--plugin <이름>]                 읽기 전용 분석(아무것도 실행하지 않는다)
 *   /addons install <폴더> [--plugin <이름>] [--namespace <이름>]
 *   /addons list | enable <id> | disable <id> | rollback <id> | remove <id> | profiles | help
 *
 * 그리고 `/<id>:<명령>` 실행(`runAddonSlashCommand`) — 통합이 켜져 있을 때만, 기존 명령 · `.claude/commands` 가 먼저다.
 *
 * 로그 계약: 이 모듈은 직접 기록하지 않는다. 슬래시 실행은 기존 감사 통로(`auditSlashCommand` — 이름 · 소요 · 결과 종류)만 지난다.
 * 화면에 내는 오류는 코드에서 만든 문구뿐이다 — fs 오류 원문(경로 · 계정명)을 싣지 않는다.
 */
import * as path from "node:path";
import type { ConnectSettings } from "../../config/schema.js";
import { en } from "../../i18n/en.js";
import { ko } from "../../i18n/ko.js";
import { resolveUserDataRoot } from "../../engine/runtime/WorkspaceDataPaths.js";
import { effectiveExecutionPolicy } from "../../engine/addons/AddonCompatibility.js";
import { diagnoseProfiles, matchProfile, profileReference, type ProfileInput } from "../../engine/addons/AddonConnectionProfiles.js";
import { ADDON_ID_PATTERN, AddonRepository, namespaceCandidate, shortDigest, type StoredAddon } from "../../engine/addons/AddonRepository.js";
import { claudeAddonsEnabled, loadAddonRuntimeSnapshot } from "../../engine/addons/AddonRuntimeSnapshot.js";
import { readGitCommit, resolveLocalSourceRoot, snapshotDirectory, sourceKeyFor } from "../../engine/addons/AddonSourceResolver.js";
import { analyzeSnapshot, type AddonAnalysis } from "../../engine/addons/ClaudeAddonParser.js";
import { resolveAddonSlash, splitArguments, substituteArguments } from "../../engine/addons/ClaudeAddonAdapters.js";
import { AddonError, type AddonComponent, type AddonDiagnostic } from "../../engine/addons/AddonTypes.js";
import type { SlashCommandResult } from "./SlashCommandRegistry.js";

/** 목록 · 진단을 화면에 낼 때의 상한(사용자 파일이 출력 크기를 정하지 않게). */
const MAX_LINES = 200;

export interface AddonsCommandContext {
  settings: ConnectSettings;
  workspaceRoot: string;
  korean: boolean;
  /** 지금 등록된 슬래시 명령 이름(별칭 포함) — 이름 충돌 표시용. */
  builtinNames: readonly string[];
  /** 시험만 넘긴다. 없으면 `userAddonsDir()`. */
  repository?: AddonRepository;
}

function t(korean: boolean, key: string, ...args: Array<string | number>): string {
  const bundle: Record<string, string> = korean ? { ...en, ...ko } : { ...en };
  return (bundle[key] ?? key).replace(/\{(\d+)\}/g, (_match, index: string) => String(args[Number(index)] ?? ""));
}

export function addonsHelpText(korean: boolean): string {
  return t(korean, "addons.help");
}

/** 인자에서 `--flag 값` 을 뽑고 나머지 위치 인자를 돌려준다. */
function parseFlags(tokens: string[], names: readonly string[]): { positional: string[]; flags: Record<string, string | undefined> } {
  const positional: string[] = [];
  const flags: Record<string, string | undefined> = {};
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i]!;
    const name = names.find((flag) => token === `--${flag}`);
    if (name) {
      flags[name] = tokens[i + 1];
      i += 1;
    } else {
      positional.push(token);
    }
  }
  return { positional, flags };
}

function errorResult(korean: boolean, error: unknown): SlashCommandResult {
  if (error instanceof AddonError) {
    return { kind: "error", message: t(korean, `addons.error.${error.code}`, error.detail ?? "") };
  }
  const code = typeof (error as NodeJS.ErrnoException | undefined)?.code === "string" ? (error as NodeJS.ErrnoException).code! : "UNKNOWN";
  return { kind: "error", message: t(korean, "addons.error.unexpected", /^[A-Z_]{2,32}$/.test(code) ? code : "UNKNOWN") };
}

function integrationLines(settings: ConnectSettings, korean: boolean): string[] {
  const lines: string[] = [];
  const policy = effectiveExecutionPolicy(settings.integrations.claudeAddons?.executionPolicy);
  lines.push(claudeAddonsEnabled(settings) ? t(korean, "addons.integration.on", policy.policy) : t(korean, "addons.integration.off"));
  if (policy.diagnostic) lines.push(t(korean, "addons.policy.unsupported"));
  try {
    if (resolveUserDataRoot().source === "volatile") lines.push(t(korean, "addons.store.volatile"));
  } catch {
    lines.push(t(korean, "addons.store.volatile"));
  }
  return lines;
}

function componentLines(components: readonly AddonComponent[], korean: boolean): string[] {
  const lines = components.slice(0, MAX_LINES).map((component) =>
    `  ${component.kind.padEnd(12)} ${component.name.padEnd(28)} ${component.status}${component.reasons.length ? `  ${component.reasons.join(", ")}` : ""}`);
  if (components.length > MAX_LINES) lines.push(`  ${t(korean, "addons.more", components.length - MAX_LINES)}`);
  return lines;
}

function diagnosticLines(diagnostics: readonly AddonDiagnostic[], korean: boolean): string[] {
  if (diagnostics.length === 0) return [];
  const shown = diagnostics.slice(0, 50).map((item) => `  ${item.code}${item.relPath ? ` (${item.relPath})` : ""}`);
  if (diagnostics.length > 50) shown.push(`  ${t(korean, "addons.more", diagnostics.length - 50)}`);
  return [t(korean, "addons.diagnostics"), ...shown];
}

function analysisLines(analysis: AddonAnalysis, label: string, korean: boolean): string[] {
  const parsed = analysis.parsed;
  return [
    t(korean, "addons.inspect.header", label),
    t(korean, "addons.inspect.plugin", parsed.pluginName ?? parsed.packageName ?? "-", parsed.declaredVersion ?? parsed.packageVersion ?? "-", parsed.layout, analysis.snapshot.files.size, shortDigest(analysis.snapshot.digest)),
    t(korean, `addons.support.${parsed.supportLevel}`),
    t(korean, "addons.components"),
    ...componentLines(parsed.components, korean),
    ...diagnosticLines(parsed.diagnostics, korean),
    t(korean, "addons.neverExecuted"),
  ];
}

function sourceLabel(root: string, pluginRel: string): string {
  return pluginRel ? `${path.basename(root)}/${pluginRel}` : path.basename(root);
}

async function analyze(spec: string | undefined, plugin: string | undefined, context: AddonsCommandContext): Promise<{ root: string; analysis: AddonAnalysis }> {
  if (!spec) throw new AddonError("ADDON_SOURCE_MISSING");
  const root = await resolveLocalSourceRoot(spec, context.workspaceRoot);
  const source = await snapshotDirectory(root);
  return { root, analysis: analyzeSnapshot(source, plugin) };
}

async function readStored(repository: AddonRepository, records: Awaited<ReturnType<AddonRepository["list"]>>): Promise<ProfileInput[]> {
  const out: ProfileInput[] = [];
  for (const record of records) {
    const stored = await repository.readGeneration(record.id, record.current).catch(() => undefined);
    out.push(stored ? { record, stored } : { record });
  }
  return out;
}

function countSupported(stored: StoredAddon | undefined, kind: AddonComponent["kind"]): number {
  return stored?.components.filter((component) => component.kind === kind && (component.status === "native" || component.status === "adapted")).length ?? 0;
}

/** `/addons …` 처리기. 던지지 않는다 — 오류는 `{ kind: "error" }` 로. */
export async function addonsCommand(args: string, context: AddonsCommandContext): Promise<SlashCommandResult> {
  const { korean } = context;
  const tokens = splitArguments(args.trim());
  const sub = (tokens.shift() ?? "help").toLowerCase();
  const repository = context.repository ?? new AddonRepository();
  try {
    switch (sub) {
      case "help":
      case "--help":
      case "-h":
        return { kind: "text", text: addonsHelpText(korean) };
      case "inspect": {
        const { positional, flags } = parseFlags(tokens, ["plugin"]);
        if (!positional[0]) return { kind: "error", message: t(korean, "addons.missingArg", sub) };
        try {
          const { root, analysis } = await analyze(positional[0], flags.plugin, context);
          return { kind: "text", text: analysisLines(analysis, sourceLabel(root, analysis.pluginRel), korean).join("\n") };
        } catch (error) {
          if (error instanceof AddonError && error.code === "ADDON_PLUGIN_SELECTION_REQUIRED") {
            const names = (error.detail ?? "").split(", ").filter(Boolean);
            return { kind: "text", text: t(korean, "addons.marketplace", names.length, names.join(", ")) };
          }
          throw error;
        }
      }
      case "install": {
        const { positional, flags } = parseFlags(tokens, ["plugin", "namespace"]);
        if (!positional[0]) return { kind: "error", message: t(korean, "addons.missingArg", sub) };
        const { root, analysis } = await analyze(positional[0], flags.plugin, context);
        const parsed = analysis.parsed;
        if (parsed.supportLevel === "unsupported") throw new AddonError("ADDON_NOTHING_SUPPORTED");
        const profile = matchProfile({ pluginName: parsed.pluginName, packageName: parsed.packageName, skillNames: parsed.components.filter((c) => c.kind === "skill").map((c) => c.name) });
        const namespace = flags.namespace !== undefined
          ? flags.namespace
          : (profile ? profileReference(profile).namespace : undefined)
            ?? namespaceCandidate(parsed.pluginName) ?? namespaceCandidate(parsed.packageName) ?? namespaceCandidate(path.basename(path.join(root, analysis.pluginRel)));
        if (!namespace || !ADDON_ID_PATTERN.test(namespace)) throw new AddonError("ADDON_BAD_NAMESPACE");
        const commit = await readGitCommit(root);
        const label = sourceLabel(root, analysis.pluginRel);
        const { record, outcome } = await repository.install({
          analysis, namespace, sourceKey: sourceKeyFor(root, analysis.pluginRel), sourceLabel: label, ...(commit ? { sourceCommit: commit } : {}),
        });
        const result = outcome === "unchanged" ? t(korean, "addons.unchanged", record.id, record.current.generation)
          : outcome === "updated" ? t(korean, "addons.updated", record.id, record.current.generation)
            : t(korean, "addons.installed", record.id, record.current.generation);
        return { kind: "text", text: [result, ...analysisLines(analysis, label, korean), ...integrationLines(context.settings, korean)].join("\n") };
      }
      case "list": {
        const records = await repository.list();
        const lines = integrationLines(context.settings, korean);
        if (records.length === 0) return { kind: "text", text: [...lines, t(korean, "addons.list.empty")].join("\n") };
        lines.push(t(korean, "addons.list.header"));
        const taken = new Set(context.builtinNames.map((name) => name.toLowerCase()));
        for (const { record, stored } of await readStored(repository, records)) {
          lines.push(`  ${record.id}  ${record.current.generation}  ${t(korean, record.enabled ? "addons.word.enabled" : "addons.word.disabled")}  ${stored?.supportLevel ?? "?"}`
            + `  skills ${countSupported(stored, "skill")} · commands ${countSupported(stored, "command")}  ${t(korean, "addons.word.installedUnverified")}`
            + `  ${record.sourceLabel}${record.sourceCommit ? `@${record.sourceCommit.slice(0, 12)}` : ""}`);
          for (const command of stored?.components.filter((component) => component.kind === "command" && component.body !== undefined) ?? []) {
            if (taken.has(`${record.namespace}:${command.name}`.toLowerCase())) lines.push(`    /${record.namespace}:${command.name}  ${t(korean, "addons.word.conflict")}`);
          }
        }
        return { kind: "text", text: lines.join("\n") };
      }
      case "enable":
      case "disable": {
        const id = tokens[0];
        if (!id) return { kind: "error", message: t(korean, "addons.missingArg", sub) };
        const record = await repository.setEnabled(id.toLowerCase(), sub === "enable");
        return { kind: "text", text: t(korean, sub === "enable" ? "addons.enabledDone" : "addons.disabledDone", record.id) };
      }
      case "rollback": {
        const id = tokens[0];
        if (!id) return { kind: "error", message: t(korean, "addons.missingArg", sub) };
        const record = await repository.rollback(id.toLowerCase());
        return { kind: "text", text: t(korean, "addons.rolledBack", record.id, record.current.generation) };
      }
      case "remove": {
        const id = tokens[0];
        if (!id) return { kind: "error", message: t(korean, "addons.missingArg", sub) };
        const { removed, filesRemoved } = await repository.remove(id.toLowerCase());
        return { kind: "text", text: t(korean, filesRemoved ? "addons.removed" : "addons.removedFilesLeft", removed.id) };
      }
      case "profiles": {
        const installed = await readStored(repository, await repository.list());
        const lines = [...integrationLines(context.settings, korean), t(korean, "addons.profiles.header")];
        for (const descriptor of diagnoseProfiles({ settings: context.settings, installed })) {
          lines.push(`  ${descriptor.id}  [${descriptor.profile}]  ${descriptor.state}${descriptor.generation ? `  ${descriptor.generation}` : ""}`);
          lines.push(`    reference: ${descriptor.source.repository} @ ${descriptor.source.commit.slice(0, 12)} · ${descriptor.declaredVersion ?? "-"}`);
          lines.push(`    reasons: ${descriptor.reasonCodes.join(", ")}`);
          const groups = new Map<string, number>();
          for (const binding of descriptor.bindings) groups.set(`${binding.kind}→${binding.target} ${binding.status}`, (groups.get(`${binding.kind}→${binding.target} ${binding.status}`) ?? 0) + 1);
          if (groups.size > 0) lines.push(`    bindings: ${[...groups].map(([key, count]) => `${key} ×${count}`).join("; ")}`);
          for (const requirement of descriptor.runtimeRequirements) {
            lines.push(`    requires ${requirement.kind} ${requirement.name}${requirement.range ? ` ${requirement.range}` : ""}${requirement.current ? ` (current ${requirement.current})` : ""}: ${requirement.state} — ${requirement.reasons.join(", ")}`);
          }
        }
        return { kind: "text", text: lines.join("\n") };
      }
      default:
        return { kind: "error", message: t(korean, "addons.unknownSub", sub) };
    }
  } catch (error) {
    return errorResult(korean, error);
  }
}

/**
 * `/<id>:<이름>` — 설치한 애드온의 명령(또는 사용자 호출 가능한 스킬)을 실행 프롬프트로 바꾼다. 통합이 꺼져 있거나 그 이름이 애드온 것이
 * 아니면 `undefined`(호출자는 종전처럼 "Unknown slash command"). 본문은 텍스트 치환만 하고 아무것도 실행하지 않는다.
 */
export async function runAddonSlashCommand(
  name: string,
  args: string,
  settings: ConnectSettings | undefined,
  korean: boolean,
  repository?: AddonRepository,
): Promise<SlashCommandResult | undefined> {
  if (!name.includes(":") || !settings || !claudeAddonsEnabled(settings)) return undefined;
  const snapshot = await loadAddonRuntimeSnapshot({ settings, ...(repository ? { repository } : {}) });
  if (!snapshot) return undefined;
  const resolution = resolveAddonSlash(snapshot, name);
  if (!resolution) return undefined;
  if (resolution.kind === "refused") {
    return { kind: "error", message: resolution.code === "addon-slash-ambiguous" ? t(korean, "addons.slash.ambiguous", name, resolution.addon.id) : t(korean, "addons.slash.notUserInvocable", name) };
  }
  const { addon, component } = resolution;
  if (/^(?:--help|-h)$/i.test(args.trim())) {
    return { kind: "text", text: t(korean, "addons.slash.help", name, component.description || "-", component.argumentHint ?? "-", addon.id, addon.generation) };
  }
  return { kind: "run", prompt: substituteArguments(component.body ?? "", args) };
}
