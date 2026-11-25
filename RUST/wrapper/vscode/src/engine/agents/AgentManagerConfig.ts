// Multi-Agent Management Mode configuration, Skill frontmatter parser, and VRAM conflict detector.
// Shares the exact `agents_config.json` schema with the Rust engine (`RUST/engine/src/agent_manager.rs`).
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { activeProfile, type ConnectSettings } from "../../config/schema.js";

export type ExecutionMode = "ALWAYS_ON" | "AUTO" | "DISABLED";
export type ExecutionStage = "PRE_PROCESS" | "PARALLEL" | "POST_PROCESS";
export type ProviderType = "openai_compatible" | "ollama_native" | "anthropic" | "gemini";

export interface AgentServerConfig {
  provider_type: ProviderType;
  base_url: string;
  api_key_ref: string;
  model_id: string;
  temperature: number;
  top_p: number;
  max_tokens: number;
  context_window: number;
  timeout_sec: number;
}

export interface SkillBinding {
  skill_id: string;
  source_path: string;
  priority: number;
  enabled: boolean;
}

export interface RoutingPolicy {
  max_parallel_sub_agents: number;
  fallback_to_main_on_sub_error: boolean;
  sub_agent_timeout_sec: number;
  serialize_same_host_different_models: boolean;
}

export interface MainAgentConfig {
  id: string;
  name: string;
  server: AgentServerConfig;
  system_prompt: string;
}

export interface SubAgentConfig {
  id: string;
  name: string;
  description: string;
  execution_mode: ExecutionMode;
  execution_stage: ExecutionStage;
  server: AgentServerConfig;
  skills: SkillBinding[];
  system_prompt: string;
  max_retries: number;
}

export interface AgentsConfig {
  version: string;
  enabled: boolean;
  routing_policy: RoutingPolicy;
  main_agent: MainAgentConfig;
  sub_agents: SubAgentConfig[];
}

export interface AgentSkillMeta {
  skill_id: string;
  name: string;
  version: string;
  description: string;
  triggers: string[];
  required_tools: string[];
  source_path: string;
  body: string;
}

export interface VramConflict {
  hostKey: string;
  agents: Array<{ id: string; name: string; modelId: string }>;
  message: string;
}

export function workspaceAgentsConfigPath(workspaceRoot: string): string {
  return path.join(workspaceRoot, ".connect-code", "agents_config.json");
}

export function globalAgentsConfigPath(): string {
  const base = process.env.APPDATA || process.env.XDG_CONFIG_HOME || path.join(os.homedir(), ".config");
  return path.join(base, "connect-code", "agents_config.json");
}

export function defaultAgentsConfig(settings?: ConnectSettings): AgentsConfig {
  const prof = settings ? activeProfile(settings) : undefined;
  const providerType: ProviderType = prof?.engine === "anthropic" ? "anthropic" : "openai_compatible";
  return {
    version: "1.0.0",
    enabled: false,
    routing_policy: {
      max_parallel_sub_agents: 3,
      fallback_to_main_on_sub_error: true,
      sub_agent_timeout_sec: 60,
      serialize_same_host_different_models: true,
    },
    main_agent: {
      id: "main_agent",
      name: "Main Orchestrator",
      server: {
        provider_type: providerType,
        base_url: prof?.baseUrl || "http://127.0.0.1:8000/v1",
        api_key_ref: "",
        model_id: prof?.model || "",
        temperature: 0.2,
        top_p: 0.9,
        max_tokens: 4096,
        context_window: 128000,
        timeout_sec: 120,
      },
      system_prompt: "",
    },
    sub_agents: [],
  };
}

export function hasActiveSubAgents(cfg: AgentsConfig | undefined): boolean {
  if (!cfg || !cfg.enabled) return false;
  return (cfg.sub_agents ?? []).some((s) => s.execution_mode !== "DISABLED");
}

function normalizeServer(srv: Partial<AgentServerConfig> | undefined, fallbackTimeout: number): AgentServerConfig {
  const p = srv?.provider_type;
  const provider_type: ProviderType =
    p === "ollama_native" || p === "anthropic" || p === "gemini" ? p : "openai_compatible";
  const ref = (srv?.api_key_ref ?? "").trim();
  // Never keep raw plaintext keys in JSON; allow only empty, env:, or keychain:
  const safeRef = ref === "" || ref.startsWith("env:") || ref.startsWith("keychain:") ? ref : "";
  return {
    provider_type,
    base_url: (srv?.base_url ?? "").trim(),
    api_key_ref: safeRef,
    model_id: (srv?.model_id ?? "").trim(),
    temperature: typeof srv?.temperature === "number" && Number.isFinite(srv.temperature)
      ? Math.max(0, Math.min(2, srv.temperature))
      : 0.2,
    top_p: typeof srv?.top_p === "number" && Number.isFinite(srv.top_p)
      ? Math.max(0, Math.min(1, srv.top_p))
      : 0.9,
    max_tokens: typeof srv?.max_tokens === "number" && srv.max_tokens > 0
      ? Math.min(200000, Math.round(srv.max_tokens))
      : 2048,
    context_window: typeof srv?.context_window === "number" && srv.context_window > 0
      ? Math.min(2000000, Math.round(srv.context_window))
      : 32768,
    timeout_sec: typeof srv?.timeout_sec === "number" && srv.timeout_sec >= 5
      ? Math.min(600, Math.round(srv.timeout_sec))
      : fallbackTimeout,
  };
}

export function normalizeAgentsConfig(raw: Partial<AgentsConfig>, settings?: ConnectSettings): AgentsConfig {
  const def = defaultAgentsConfig(settings);
  const rp = raw.routing_policy ?? def.routing_policy;
  const defaultTo = Math.max(5, Math.min(600, Math.round(rp.sub_agent_timeout_sec ?? 60)));
  const mainRaw = raw.main_agent ?? def.main_agent;
  const subsRaw = Array.isArray(raw.sub_agents) ? raw.sub_agents : [];
  return {
    version: raw.version || "1.0.0",
    enabled: Boolean(raw.enabled),
    routing_policy: {
      max_parallel_sub_agents: Math.max(1, Math.min(16, Math.round(rp.max_parallel_sub_agents ?? 3))),
      fallback_to_main_on_sub_error: rp.fallback_to_main_on_sub_error !== false,
      sub_agent_timeout_sec: defaultTo,
      serialize_same_host_different_models: rp.serialize_same_host_different_models !== false,
    },
    main_agent: {
      id: (mainRaw.id || "main_agent").trim() || "main_agent",
      name: (mainRaw.name || "Main Orchestrator").trim() || "Main Orchestrator",
      server: normalizeServer(mainRaw.server, 120),
      system_prompt: mainRaw.system_prompt ?? "",
    },
    sub_agents: subsRaw.map((s, idx) => {
      const mode: ExecutionMode =
        s.execution_mode === "ALWAYS_ON" || s.execution_mode === "DISABLED" ? s.execution_mode : "AUTO";
      const stage: ExecutionStage =
        s.execution_stage === "PRE_PROCESS" || s.execution_stage === "POST_PROCESS"
          ? s.execution_stage
          : "PARALLEL";
      const skills: SkillBinding[] = Array.isArray(s.skills)
        ? s.skills
            .map((sk, si) => ({
              skill_id: (sk.skill_id ?? "").trim(),
              source_path: (sk.source_path ?? "").trim(),
              priority: typeof sk.priority === "number" ? sk.priority : si + 1,
              enabled: sk.enabled !== false,
            }))
            .filter((sk) => sk.skill_id || sk.source_path)
            .sort((a, b) => a.priority - b.priority)
        : [];
      return {
        id: (s.id || `sub_agent_${idx + 1}`).trim(),
        name: (s.name || `Sub-Agent ${idx + 1}`).trim(),
        description: (s.description ?? "").trim(),
        execution_mode: mode,
        execution_stage: stage,
        server: normalizeServer(s.server, defaultTo),
        skills,
        system_prompt: s.system_prompt ?? "",
        max_retries: Math.max(0, Math.min(5, Math.round(s.max_retries ?? 2))),
      };
    }),
  };
}

export function loadExistingAgentsConfig(workspaceRoot: string, settings?: ConnectSettings): AgentsConfig | undefined {
  for (const candidate of [workspaceAgentsConfigPath(workspaceRoot), globalAgentsConfigPath()]) {
    try {
      if (!fs.existsSync(candidate)) continue;
      const text = fs.readFileSync(candidate, "utf8");
      const parsed = JSON.parse(text) as Partial<AgentsConfig>;
      return normalizeAgentsConfig(parsed, settings);
    } catch {
      // Ignore corrupt file and fall back
    }
  }
  return undefined;
}

export function loadAgentsConfig(workspaceRoot: string, settings?: ConnectSettings): AgentsConfig {
  return loadExistingAgentsConfig(workspaceRoot, settings) ?? defaultAgentsConfig(settings);
}

export function validateAgentsConfig(cfg: AgentsConfig): string[] {
  const errors: string[] = [];
  if (!cfg.main_agent?.id?.trim()) errors.push("main_agent.id is required");
  if (!cfg.main_agent?.name?.trim()) errors.push("main_agent.name is required");
  const seen = new Set<string>([cfg.main_agent?.id?.trim() || "main_agent"]);
  for (const sub of cfg.sub_agents ?? []) {
    if (!sub.id?.trim()) errors.push("sub_agent.id is required");
    if (seen.has(sub.id)) errors.push(`Duplicate agent id: ${sub.id}`);
    seen.add(sub.id);
    if (sub.execution_mode !== "DISABLED") {
      if (!sub.server?.base_url?.trim()) {
        errors.push(`Active sub-agent '${sub.name || sub.id}' requires base_url`);
      } else if (!/^https?:\/\/|^stub:\/\//i.test(sub.server.base_url.trim())) {
        errors.push(`Invalid base_url for '${sub.name || sub.id}': ${sub.server.base_url}`);
      }
    }
  }
  return errors;
}

export function saveAgentsConfig(workspaceRoot: string, cfg: AgentsConfig): string {
  const normalized = normalizeAgentsConfig(cfg);
  const dest = workspaceAgentsConfigPath(workspaceRoot);
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  const tmp = `${dest}.tmp.${process.pid}.${Date.now()}`;
  fs.writeFileSync(tmp, `${JSON.stringify(normalized, null, 2)}\n`, "utf8");
  fs.renameSync(tmp, dest);
  return dest;
}

export async function resolveAgentApiKey(apiKeyRef: string, secrets: ApiKeyStore): Promise<string | undefined> {
  const trimmed = (apiKeyRef ?? "").trim();
  if (!trimmed) return undefined;
  if (trimmed.startsWith("env:")) {
    const varName = trimmed.slice(4).trim();
    return varName ? process.env[varName]?.trim() || undefined : undefined;
  }
  if (trimmed.startsWith("keychain:")) {
    const sid = trimmed.slice("keychain:".length).trim();
    if (!sid) return undefined;
    const val = (await secrets.getApiKey(`connectCode.agent.${sid}`)) ?? (await secrets.getApiKey(`agent:${sid}`));
    return val?.trim() || undefined;
  }
  return undefined;
}

export async function saveAgentSecret(agentId: string, rawKey: string, secrets: ApiKeyStore): Promise<string> {
  const sid = agentId.trim();
  if (!sid) throw new Error("agentId is required");
  const storageKey = `connectCode.agent.${sid}`;
  if (!rawKey.trim()) {
    await secrets.deleteApiKey(storageKey);
    return "";
  }
  await secrets.setApiKey(storageKey, rawKey.trim());
  return `keychain:${sid}`;
}

export function slugifyId(input: string): string {
  return input
    .toLowerCase()
    .replace(/[^a-z0-9가-힣_-]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 64);
}

export function parseAgentSkillMd(raw: string, sourcePath: string): AgentSkillMeta | undefined {
  const text = raw.replace(/^\uFEFF/, "").trim();
  if (!text) return undefined;
  let fm: Record<string, string | string[]> = {};
  let body = text;

  const match = text.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$/);
  if (match) {
    const yamlBlock = match[1];
    body = match[2].trim();
    let currentListKey: string | undefined;
    for (const rawLine of yamlBlock.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line || line.startsWith("#")) continue;
      if (currentListKey && line.startsWith("-")) {
        const val = line.slice(1).trim().replace(/^["']|["']$/g, "");
        if (val) {
          const arr = Array.isArray(fm[currentListKey]) ? (fm[currentListKey] as string[]) : [];
          arr.push(val);
          fm[currentListKey] = arr;
        }
        continue;
      }
      const kv = line.match(/^([A-Za-z0-9_-]+)\s*:\s*(.*)$/);
      if (kv) {
        const k = kv[1].toLowerCase();
        const v = kv[2].trim();
        if (!v) {
          currentListKey = k;
          fm[k] = [];
        } else if (v.startsWith("[") && v.endsWith("]")) {
          currentListKey = undefined;
          fm[k] = v
            .slice(1, -1)
            .split(",")
            .map((s) => s.trim().replace(/^["']|["']$/g, ""))
            .filter(Boolean);
        } else {
          currentListKey = undefined;
          fm[k] = v.replace(/^["']|["']$/g, "");
        }
      }
    }
  }

  const strOf = (k: string): string => (typeof fm[k] === "string" ? (fm[k] as string) : "");
  const listOf = (k: string): string[] => (Array.isArray(fm[k]) ? (fm[k] as string[]) : []);
  const fallbackName = path.basename(sourcePath).replace(/\.md$/i, "") || "skill";
  const name = strOf("name") || strOf("skill_id") || fallbackName;
  const skill_id = slugifyId(strOf("skill_id") || name);
  if (!skill_id || !body) return undefined;
  return {
    skill_id,
    name,
    version: strOf("version") || "1.0.0",
    description: strOf("description"),
    triggers: listOf("triggers"),
    required_tools: listOf("required_tools"),
    source_path: sourcePath,
    body: body.slice(0, 16000),
  };
}

function collectSkillFiles(dir: string, out: string[], depth = 0): void {
  if (depth > 3 || !fs.existsSync(dir)) return;
  let entries: Array<{ name: string; isDirectory(): boolean; isFile(): boolean }>;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name === ".git" || entry.name === "target") continue;
      collectSkillFiles(full, out, depth + 1);
    } else if (entry.isFile()) {
      if (entry.name.toLowerCase() === "skill.md" || (depth === 0 && entry.name.toLowerCase().endsWith(".md"))) {
        out.push(full);
      }
    }
  }
}

export function discoverAvailableSkills(workspaceRoot: string, extraPaths: readonly string[] = []): AgentSkillMeta[] {
  const files: string[] = [];
  for (const base of [
    path.join(workspaceRoot, "skills"),
    path.join(workspaceRoot, ".connect-code", "skills"),
    path.join(workspaceRoot, ".claude", "skills"),
    ...extraPaths,
  ]) {
    if (!base) continue;
    const resolved = path.isAbsolute(base) ? base : path.join(workspaceRoot, base);
    try {
      if (fs.existsSync(resolved)) {
        if (fs.statSync(resolved).isFile()) files.push(resolved);
        else collectSkillFiles(resolved, files, 0);
      }
    } catch {
      // ignore
    }
  }
  const seen = new Set<string>();
  const out: AgentSkillMeta[] = [];
  for (const f of files) {
    const key = path.resolve(f).toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    try {
      const raw = fs.readFileSync(f, "utf8");
      const meta = parseAgentSkillMd(raw, f);
      if (meta) out.push(meta);
    } catch {
      // ignore
    }
  }
  out.sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
  return out;
}

export function importSkillMarkdown(workspaceRoot: string, fileName: string, rawContent: string): AgentSkillMeta {
  if (!rawContent.trim()) throw new Error("Skill file content is empty.");
  const parsed = parseAgentSkillMd(rawContent, fileName);
  if (!parsed) throw new Error("Invalid SKILL.md format (name and body required).");
  const slug = parsed.skill_id || slugifyId(parsed.name);
  if (!slug) throw new Error("Cannot derive skill_id.");
  const destDir = path.join(workspaceRoot, ".connect-code", "skills", slug);
  fs.mkdirSync(destDir, { recursive: true });
  fs.writeFileSync(path.join(destDir, "SKILL.md"), rawContent, "utf8");
  return {
    ...parsed,
    source_path: `./.connect-code/skills/${slug}/SKILL.md`,
  };
}

export function loadBoundSkillMeta(binding: SkillBinding, workspaceRoot: string): AgentSkillMeta | undefined {
  const p = binding.source_path?.trim();
  if (!p) return undefined;
  const resolved = path.isAbsolute(p) ? p : path.join(workspaceRoot, p);
  try {
    const raw = fs.readFileSync(resolved, "utf8");
    return parseAgentSkillMd(raw, resolved);
  } catch {
    return undefined;
  }
}

let agentUiLanguage: "ko" | "en" = "en";

/** 호스트가 해석한 UI 언어(설정 `language`)를 고정한다 — 사용자에게 보이는 에이전트 관리 문구가 따른다. */
export function setAgentUiLanguage(lang: "ko" | "en"): void {
  agentUiLanguage = lang;
}

/** 사용자에게 보이는 문구를 현재 UI 언어로 고른다 (모델에게 가는 문구는 영어로 고정). */
export function amText(ko: string, en: string): string {
  return agentUiLanguage === "ko" ? ko : en;
}

export function normalizeHostKey(baseUrl: string): string {
  const trimmed = (baseUrl ?? "").trim().toLowerCase();
  const withoutScheme = trimmed.replace(/^(https?|stub):\/\//, "");
  const hostPort = withoutScheme.split("/")[0] ?? "";
  return hostPort.replace(/^localhost(?=:|$)/, "127.0.0.1");
}

export function detectVramConflicts(cfg: AgentsConfig): VramConflict[] {
  const byHost = new Map<string, Array<{ id: string; name: string; modelId: string }>>();
  const push = (id: string, name: string, srv: AgentServerConfig) => {
    const hk = normalizeHostKey(srv.base_url);
    const model = (srv.model_id ?? "").trim();
    if (!hk || !model) return;
    const arr = byHost.get(hk) ?? [];
    arr.push({ id, name, modelId: model });
    byHost.set(hk, arr);
  };
  push(cfg.main_agent.id, cfg.main_agent.name, cfg.main_agent.server);
  for (const sub of cfg.sub_agents ?? []) {
    if (sub.execution_mode === "DISABLED") continue;
    push(sub.id, sub.name, sub.server);
  }
  const conflicts: VramConflict[] = [];
  for (const [hostKey, agents] of [...byHost.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
    const distinct = new Set(agents.map((a) => a.modelId.toLowerCase()));
    if (distinct.size > 1) {
      conflicts.push({
        hostKey,
        agents,
        message: amText(
          `동일 호스트(${hostKey})에 서로 다른 모델(${[...distinct].join(", ")})이 배치되어 GPU VRAM 스와핑이 발생할 수 있습니다. 순차 실행 큐가 적용됩니다.`,
          `Different models (${[...distinct].join(", ")}) share host ${hostKey}; GPU VRAM swapping may occur. A sequential queue is applied.`,
        ),
      });
    }
  }
  return conflicts;
}
