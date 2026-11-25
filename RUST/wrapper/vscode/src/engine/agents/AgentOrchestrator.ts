// Multi-Agent Orchestrator runtime for VS Code host:
// - Per-agent connection testing & model probing (openai_compatible / ollama_native / anthropic / gemini)
// - Same-host different-model VRAM sequential queue (HostExecutionScheduler)
// - 2-Stage Progressive Disclosure for AUTO sub-agents (`call_sub_agent` ToolImplementation)
// - ALWAYS_ON stage runner (`PRE_PROCESS` | `PARALLEL` | `POST_PROCESS`) with retry & fallback
import type { ApiKeyStore } from "../../config/SecretStore.js";
import type { ToolImplementation } from "../tools/specs.js";
import {
  amText,
  detectVramConflicts,
  loadBoundSkillMeta,
  normalizeHostKey,
  resolveAgentApiKey,
  type AgentServerConfig,
  type AgentsConfig,
  type ExecutionStage,
  type SubAgentConfig,
} from "./AgentManagerConfig.js";

export interface ConnectionTestResult {
  ok: boolean;
  status: "ok" | "auth_error" | "unreachable" | "model_not_found";
  latencyMs: number;
  models: string[];
  modelFound?: boolean;
  message: string;
}

export interface AgentStatusUpdate {
  agentId: string;
  name: string;
  stage: string;
  status: "idle" | "running" | "done" | "error" | "fallback";
  latencyMs?: number;
  message: string;
}

export interface TaskPayload {
  task_id: string;
  stage: string;
  objective: string;
  context_summary: string;
  expected_output_format: string;
  parent_draft?: string;
}

export interface SubAgentResult {
  agent_id: string;
  name: string;
  stage: string;
  ok: boolean;
  output: string;
  error?: string;
  latency_ms: number;
  fallback_used: boolean;
}

/** Per-host FIFO async mutex to prevent VRAM thrashing when multiple models share one local GPU host. */
export class HostExecutionScheduler {
  private readonly queues = new Map<string, Promise<void>>();
  private readonly contested: Set<string>;
  private readonly enabled: boolean;

  constructor(cfg: AgentsConfig) {
    this.contested = new Set(detectVramConflicts(cfg).map((c) => c.hostKey));
    this.enabled = cfg.routing_policy.serialize_same_host_different_models !== false;
  }

  async withHostLock<T>(baseUrl: string, fn: () => Promise<T>): Promise<T> {
    if (!this.enabled) return fn();
    const hk = normalizeHostKey(baseUrl);
    if (!this.contested.has(hk)) return fn();
    const prev = this.queues.get(hk) ?? Promise.resolve();
    let release!: () => void;
    const next = new Promise<void>((res) => { release = res; });
    const tail = prev.then(() => next, () => next);
    this.queues.set(hk, tail);
    await prev.catch(() => undefined);
    try {
      return await fn();
    } finally {
      release();
    }
  }
}

export async function testServerConnection(
  server: AgentServerConfig,
  secrets: ApiKeyStore,
): Promise<ConnectionTestResult> {
  const started = Date.now();
  const base = (server.base_url ?? "").trim().replace(/\/+$/, "");
  if (!base) {
    return { ok: false, status: "unreachable", latencyMs: 0, models: [], message: amText("Base URL이 비어 있습니다.", "Base URL is empty.") };
  }
  if (base.startsWith("stub://")) {
    const model = server.model_id?.trim() || "stub-model";
    return { ok: true, status: "ok", latencyMs: Date.now() - started, models: [model], modelFound: true, message: "Stub server ready" };
  }
  const apiKey = await resolveAgentApiKey(server.api_key_ref, secrets);
  const controller = new AbortController();
  const timeoutMs = Math.max(3000, Math.min(30000, (server.timeout_sec || 15) * 1000));
  const timer = setTimeout(() => controller.abort(), timeoutMs);

  let probeUrl = `${base}/models`;
  const headers: Record<string, string> = {};
  const isOllama = server.provider_type === "ollama_native";
  if (isOllama) {
    probeUrl = `${base.replace(/\/v1$/i, "")}/api/tags`;
  } else if (server.provider_type === "anthropic") {
    headers["anthropic-version"] = "2023-06-01";
    if (apiKey) headers["x-api-key"] = apiKey;
  } else if (server.provider_type === "gemini") {
    probeUrl = apiKey ? `${base}/models?key=${encodeURIComponent(apiKey)}` : `${base}/models`;
  } else if (apiKey) {
    headers["Authorization"] = `Bearer ${apiKey}`;
  }

  try {
    const resp = await fetch(probeUrl, { method: "GET", headers, signal: controller.signal });
    const latencyMs = Date.now() - started;
    if (resp.status === 401 || resp.status === 403) {
      return { ok: false, status: "auth_error", latencyMs, models: [], message: amText(`인증 오류 (HTTP ${resp.status})`, `Authentication error (HTTP ${resp.status})`) };
    }
    if (!resp.ok) {
      return { ok: false, status: "unreachable", latencyMs, models: [], message: amText(`서버 오류 (HTTP ${resp.status})`, `Server error (HTTP ${resp.status})`) };
    }
    const json = (await resp.json().catch(() => ({}))) as Record<string, unknown>;
    let models: string[] = [];
    if (isOllama && Array.isArray(json.models)) {
      models = json.models
        .map((m) => (m && typeof m === "object" ? String((m as Record<string, unknown>).name ?? "") : ""))
        .filter(Boolean);
    } else if (Array.isArray(json.data)) {
      models = json.data
        .map((m) => (m && typeof m === "object" ? String((m as Record<string, unknown>).id ?? "") : ""))
        .filter(Boolean);
    } else if (Array.isArray(json.models)) {
      models = json.models
        .map((m) => (m && typeof m === "object" ? String((m as Record<string, unknown>).name ?? "").replace(/^models\//, "") : ""))
        .filter(Boolean);
    }
    const want = server.model_id?.trim();
    const modelFound = want ? models.some((m) => m === want || m.endsWith(`/${want}`)) : undefined;
    if (want && models.length > 0 && !modelFound) {
      return {
        ok: true,
        status: "model_not_found",
        latencyMs,
        models,
        modelFound: false,
        message: amText(`연결됨 (${models.length}개 모델, '${want}' 미목록)`, `Connected (${models.length} models, '${want}' not listed)`),
      };
    }
    return {
      ok: true,
      status: "ok",
      latencyMs,
      models,
      modelFound,
      message: amText(`연결 정상 (${models.length}개 모델)`, `Connected (${models.length} models)`),
    };
  } catch (err) {
    return {
      ok: false,
      status: "unreachable",
      latencyMs: Date.now() - started,
      models: [],
      message: err instanceof Error ? err.message : String(err),
    };
  } finally {
    clearTimeout(timer);
  }
}

/** Stage 2: build isolated sub-agent system prompt with bound skill bodies sorted by priority. */
export function buildSubAgentSystemPrompt(sub: SubAgentConfig, workspaceRoot: string): { prompt: string; requiredTools: string[] } {
  const parts: string[] = [];
  parts.push(
    sub.system_prompt?.trim()
      ? sub.system_prompt.trim()
      : `You are the specialised sub-agent '${sub.name}'. Focus on the Task Payload from the main orchestrator and return a concise, accurate result.`,
  );
  const bindings = (sub.skills ?? [])
    .filter((s) => s.enabled !== false)
    .slice()
    .sort((a, b) => (a.priority ?? 0) - (b.priority ?? 0));
  const requiredTools: string[] = [];
  const seen = new Set<string>();
  for (const b of bindings) {
    const meta = loadBoundSkillMeta(b, workspaceRoot);
    if (!meta) continue;
    parts.push(`## Skill: ${meta.name} (v${meta.version}, priority ${b.priority})\n${meta.body}`);
    for (const t of meta.required_tools) {
      const k = t.toLowerCase();
      if (!seen.has(k)) {
        seen.add(k);
        requiredTools.push(t);
      }
    }
  }
  return { prompt: parts.join("\n\n"), requiredTools };
}

async function callSingleBackend(
  server: AgentServerConfig,
  systemPrompt: string,
  userContent: string,
  secrets: ApiKeyStore,
  timeoutSec: number,
  abortSignal?: AbortSignal,
): Promise<string> {
  const base = (server.base_url ?? "").trim().replace(/\/+$/, "");
  if (base.startsWith("stub://")) {
    return `[stub:${server.model_id || "sub"}] ${userContent.slice(0, 120)}`;
  }
  const apiKey = await resolveAgentApiKey(server.api_key_ref, secrets);
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), Math.max(5, timeoutSec) * 1000);
  const onOuterAbort = () => ctrl.abort();
  abortSignal?.addEventListener("abort", onOuterAbort, { once: true });

  try {
    if (server.provider_type === "ollama_native") {
      const root = base.replace(/\/v1$/i, "");
      const resp = await fetch(`${root}/api/chat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        signal: ctrl.signal,
        body: JSON.stringify({
          model: server.model_id,
          stream: false,
          options: { temperature: server.temperature, top_p: server.top_p, num_predict: server.max_tokens },
          messages: [
            { role: "system", content: systemPrompt },
            { role: "user", content: userContent },
          ],
        }),
      });
      if (!resp.ok) throw new Error(`Ollama HTTP ${resp.status}: ${(await resp.text()).slice(0, 240)}`);
      const data = (await resp.json()) as { message?: { content?: string } };
      return data.message?.content ?? "";
    }
    if (server.provider_type === "anthropic") {
      const headers: Record<string, string> = {
        "Content-Type": "application/json",
        "anthropic-version": "2023-06-01",
      };
      if (apiKey) headers["x-api-key"] = apiKey;
      const resp = await fetch(`${base}/messages`, {
        method: "POST",
        headers,
        signal: ctrl.signal,
        body: JSON.stringify({
          model: server.model_id,
          max_tokens: Math.max(256, server.max_tokens || 2048),
          temperature: server.temperature,
          system: systemPrompt,
          messages: [{ role: "user", content: userContent }],
        }),
      });
      if (!resp.ok) throw new Error(`Anthropic HTTP ${resp.status}: ${(await resp.text()).slice(0, 240)}`);
      const data = (await resp.json()) as { content?: Array<{ text?: string }> };
      return (data.content ?? []).map((b) => b.text ?? "").join("");
    }
    if (server.provider_type === "gemini") {
      const url = apiKey
        ? `${base}/models/${encodeURIComponent(server.model_id)}:generateContent?key=${encodeURIComponent(apiKey)}`
        : `${base}/models/${encodeURIComponent(server.model_id)}:generateContent`;
      const resp = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        signal: ctrl.signal,
        body: JSON.stringify({
          systemInstruction: { parts: [{ text: systemPrompt }] },
          contents: [{ role: "user", parts: [{ text: userContent }] }],
          generationConfig: { temperature: server.temperature, topP: server.top_p, maxOutputTokens: server.max_tokens },
        }),
      });
      if (!resp.ok) throw new Error(`Gemini HTTP ${resp.status}: ${(await resp.text()).slice(0, 240)}`);
      const data = (await resp.json()) as { candidates?: Array<{ content?: { parts?: Array<{ text?: string }> } }> };
      return (data.candidates?.[0]?.content?.parts ?? []).map((p) => p.text ?? "").join("");
    }
    // openai_compatible
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (apiKey) headers["Authorization"] = `Bearer ${apiKey}`;
    const resp = await fetch(`${base}/chat/completions`, {
      method: "POST",
      headers,
      signal: ctrl.signal,
      body: JSON.stringify({
        model: server.model_id,
        stream: false,
        temperature: server.temperature,
        top_p: server.top_p,
        max_tokens: server.max_tokens,
        messages: [
          { role: "system", content: systemPrompt },
          { role: "user", content: userContent },
        ],
      }),
    });
    if (!resp.ok) throw new Error(`HTTP ${resp.status}: ${(await resp.text()).slice(0, 240)}`);
    const data = (await resp.json()) as { choices?: Array<{ message?: { content?: string } }> };
    return data.choices?.[0]?.message?.content ?? "";
  } finally {
    clearTimeout(timer);
    abortSignal?.removeEventListener("abort", onOuterAbort);
  }
}

export async function invokeSubAgent(
  sub: SubAgentConfig,
  payload: TaskPayload,
  cfg: AgentsConfig,
  workspaceRoot: string,
  secrets: ApiKeyStore,
  scheduler: HostExecutionScheduler,
  abortSignal?: AbortSignal,
): Promise<SubAgentResult> {
  const started = Date.now();
  const { prompt: sysPrompt } = buildSubAgentSystemPrompt(sub, workspaceRoot);
  const userParts = [`[Task ID: ${payload.task_id} | Stage: ${payload.stage}]`, `Objective:\n${payload.objective}`];
  if (payload.context_summary?.trim()) userParts.push(`Context Summary:\n${payload.context_summary}`);
  if (payload.parent_draft?.trim()) userParts.push(`Main Agent Draft (for review/post-process):\n${payload.parent_draft}`);
  userParts.push(`Expected Output Format: ${payload.expected_output_format || "markdown"}`);
  const userContent = userParts.join("\n\n");

  const timeoutSec = sub.server.timeout_sec || cfg.routing_policy.sub_agent_timeout_sec || 60;
  const maxAttempts = Math.max(1, (sub.max_retries ?? 0) + 1);
  let lastErr = "";

  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    try {
      const output = await scheduler.withHostLock(sub.server.base_url, () =>
        callSingleBackend(sub.server, sysPrompt, userContent, secrets, timeoutSec, abortSignal),
      );
      return {
        agent_id: sub.id,
        name: sub.name,
        stage: payload.stage,
        ok: true,
        output,
        latency_ms: Date.now() - started,
        fallback_used: false,
      };
    } catch (err) {
      lastErr = err instanceof Error ? err.message : String(err);
      if (abortSignal?.aborted || attempt >= maxAttempts) break;
      await new Promise((r) => setTimeout(r, 350 * attempt));
    }
  }
  return {
    agent_id: sub.id,
    name: sub.name,
    stage: payload.stage,
    ok: false,
    output: "",
    error: lastErr || "Sub-agent invocation failed",
    latency_ms: Date.now() - started,
    fallback_used: cfg.routing_policy.fallback_to_main_on_sub_error !== false,
  };
}

export async function runStageSubAgents(
  stage: ExecutionStage,
  cfg: AgentsConfig,
  objective: string,
  contextSummary: string,
  parentDraft: string | undefined,
  workspaceRoot: string,
  secrets: ApiKeyStore,
  scheduler: HostExecutionScheduler,
  onStatus: (update: AgentStatusUpdate) => void,
  abortSignal?: AbortSignal,
): Promise<SubAgentResult[]> {
  if (!cfg.enabled) return [];
  const targets = (cfg.sub_agents ?? []).filter(
    (s) => s.execution_mode === "ALWAYS_ON" && s.execution_stage === stage,
  );
  if (targets.length === 0) return [];

  const maxPar = Math.max(1, Math.min(16, cfg.routing_policy.max_parallel_sub_agents || 3));
  const results: SubAgentResult[] = [];
  let cursor = 0;

  async function worker(): Promise<void> {
    while (cursor < targets.length) {
      const idx = cursor++;
      const sub = targets[idx];
      onStatus({
        agentId: sub.id,
        name: sub.name,
        stage,
        status: "running",
        message: amText(`${stage} 단계 실행 중 (${sub.server.model_id || sub.server.base_url})`, `Running ${stage} stage (${sub.server.model_id || sub.server.base_url})`),
      });
      const res = await invokeSubAgent(
        sub,
        {
          task_id: `${stage.toLowerCase()}_${idx + 1}`,
          stage,
          objective,
          context_summary: contextSummary,
          expected_output_format: "markdown",
          parent_draft: parentDraft,
        },
        cfg,
        workspaceRoot,
        secrets,
        scheduler,
        abortSignal,
      );
      onStatus({
        agentId: res.agent_id,
        name: res.name,
        stage,
        status: res.ok ? "done" : res.fallback_used ? "fallback" : "error",
        latencyMs: res.latency_ms,
        message: res.ok ? amText(`완료 (${res.latency_ms}ms)`, `Done (${res.latency_ms}ms)`) : (res.error ?? amText("오류", "Error")),
      });
      results.push(res);
    }
  }

  await Promise.all(Array.from({ length: Math.min(maxPar, targets.length) }, () => worker()));
  return results;
}

/** Stage 1: build `call_sub_agent` ToolImplementation exposing only AUTO sub-agent summaries & triggers. */
export function createCallSubAgentTool(
  cfg: AgentsConfig,
  workspaceRoot: string,
  secrets: ApiKeyStore,
  scheduler: HostExecutionScheduler,
  onStatus: (update: AgentStatusUpdate) => void,
): ToolImplementation | undefined {
  if (!cfg.enabled) return undefined;
  const autoSubs = (cfg.sub_agents ?? []).filter((s) => s.execution_mode === "AUTO");
  if (autoSubs.length === 0) return undefined;

  const catalogLines = autoSubs.map((sub) => {
    const skillSummaries = (sub.skills ?? [])
      .filter((sk) => sk.enabled !== false)
      .map((sk) => loadBoundSkillMeta(sk, workspaceRoot))
      .filter((m): m is NonNullable<typeof m> => Boolean(m))
      .map((m) =>
        m.triggers.length > 0
          ? `${m.name} [triggers: ${m.triggers.join(", ")}] (${m.description})`
          : `${m.name} (${m.description})`,
      );
    const skillsPart = skillSummaries.length > 0 ? ` | Skills: ${skillSummaries.join("; ")}` : "";
    return `- ${sub.id} (${sub.name}): ${sub.description}${skillsPart}`;
  });

  return {
    spec: {
      name: "call_sub_agent",
      description: `Delegate a task to a specialised sub-agent (AUTO mode). Call only when needed.\nAvailable sub-agents:\n${catalogLines.join("\n")}`,
      permission: "internal",
      hostSupport: { vsix: true, cli: true },
      inputSchema: {
        type: "object",
        properties: {
          agent_id: {
            type: "string",
            enum: autoSubs.map((s) => s.id),
            description: "ID of the sub-agent to call",
          },
          objective: { type: "string", description: "Concrete task instruction for the sub-agent" },
          context_summary: { type: "string", description: "Condensed background (context isolation)" },
          expected_output_format: { type: "string", enum: ["markdown", "json", "text"] },
        },
        required: ["agent_id", "objective"],
      },
    },
    async execute(rawInput, context) {
      const inp = (rawInput && typeof rawInput === "object" ? rawInput : {}) as Record<string, unknown>;
      const targetId = String(inp.agent_id ?? "");
      const sub = cfg.sub_agents.find((s) => s.id === targetId && s.execution_mode !== "DISABLED");
      if (!sub) {
        return { ok: false, content: amText(`활성화된 하위 에이전트 '${targetId}'를 찾을 수 없습니다.`, `Active sub-agent '${targetId}' not found.`) };
      }
      onStatus({
        agentId: sub.id,
        name: sub.name,
        stage: "AUTO",
        status: "running",
        message: amText(`AUTO 위임 실행 중 (${sub.server.model_id || sub.server.base_url})`, `Delegated (AUTO) run in progress (${sub.server.model_id || sub.server.base_url})`),
      });
      const res = await invokeSubAgent(
        sub,
        {
          task_id: `auto_${Date.now()}`,
          stage: "AUTO",
          objective: String(inp.objective ?? ""),
          context_summary: String(inp.context_summary ?? ""),
          expected_output_format: String(inp.expected_output_format ?? "markdown"),
        },
        cfg,
        workspaceRoot,
        secrets,
        scheduler,
        context.abortSignal,
      );
      onStatus({
        agentId: res.agent_id,
        name: res.name,
        stage: "AUTO",
        status: res.ok ? "done" : res.fallback_used ? "fallback" : "error",
        latencyMs: res.latency_ms,
        message: res.ok ? amText(`완료 (${res.latency_ms}ms)`, `Done (${res.latency_ms}ms)`) : (res.error ?? amText("오류", "Error")),
      });
      if (res.ok) {
        return {
          ok: true,
          content: res.output,
          data: { agent_id: res.agent_id, name: res.name, latency_ms: res.latency_ms },
        };
      }
      if (res.fallback_used) {
        return {
          ok: true,
          content: `[Sub-Agent Fallback Notice: ${res.name} failed — ${res.error}] The main agent must complete the task directly.`,
          data: { fallback_to_main: true, agent_id: res.agent_id, error: res.error },
        };
      }
      return { ok: false, content: res.error ?? "Sub-agent execution failed." };
    },
  };
}
