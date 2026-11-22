import type { ConnectSettings } from "../config/schema.js";
import { safeFetch } from "../engine/net/SafeFetch.js";

export type AgentUniversityStatusCode = "disabled" | "missing_endpoint" | "configured" | "unavailable" | "available";

export interface AgentUniversityStatusResult {
  enabled: boolean;
  state: AgentUniversityStatusCode;
  endpoint?: string;
  message: string;
}

export interface AgentUniversityProbe {
  probe(endpoint: string): Promise<boolean>;
}

export function agentUniversityConfigStatus(settings: ConnectSettings): AgentUniversityStatusResult {
  if (!settings.optional.agentUniversity.enabled) return result(false, "disabled");
  const endpoint = settings.optional.agentUniversity.endpoint;
  if (!endpoint) return result(true, "missing_endpoint");
  return result(true, "configured", endpoint);
}

export async function agentUniversityStatus(settings: ConnectSettings, probe: AgentUniversityProbe = defaultProbe): Promise<AgentUniversityStatusResult> {
  const configured = agentUniversityConfigStatus(settings);
  if (configured.state !== "configured" || !configured.endpoint) return configured;
  try {
    const available = await probe.probe(configured.endpoint);
    return result(true, available ? "available" : "unavailable", configured.endpoint);
  } catch {
    return result(true, "unavailable", configured.endpoint);
  }
}

const defaultProbe: AgentUniversityProbe = {
  async probe(endpoint: string): Promise<boolean> {
    const response = await safeFetch(endpoint, { method: "GET" });
    return response.ok;
  },
};

function result(enabled: boolean, state: AgentUniversityStatusCode, endpoint?: string): AgentUniversityStatusResult {
  return { enabled, state, endpoint, message: messageFor(state, endpoint) };
}

function messageFor(state: AgentUniversityStatusCode, endpoint?: string): string {
  if (state === "disabled") return "Agent University bridge is disabled.";
  if (state === "missing_endpoint") return "Agent University bridge is enabled but no endpoint is configured.";
  if (state === "configured") return `Agent University bridge endpoint is configured: ${endpoint}.`;
  if (state === "available") return `Agent University bridge endpoint is available: ${endpoint}.`;
  return `Agent University bridge endpoint is unavailable: ${endpoint}.`;
}
