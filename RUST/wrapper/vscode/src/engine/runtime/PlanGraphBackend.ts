import type { ConnectSettings } from "../../config/schema.js";

export interface PlanGraphBackendStatus {
  requested: ConnectSettings["plan"]["graphBackend"];
  active: "native" | "langgraph";
  degraded: boolean;
  message: string;
}

export function resolvePlanGraphBackend(settings: Pick<ConnectSettings, "plan">): PlanGraphBackendStatus {
  if (settings.plan.graphBackend === "langgraph") {
    return {
      requested: "langgraph",
      active: "langgraph",
      degraded: false,
      message: "LangGraph execution mode: critical-path phase scheduling active.",
    };
  }
  return {
    requested: "native",
    active: "native",
    degraded: false,
    message: "Native PlanGraph backend active.",
  };
}

export function planGraphBackendLine(status: PlanGraphBackendStatus): string {
  return `graphBackend: requested=${status.requested} active=${status.active}${status.degraded ? " degraded=true" : ""} - ${status.message}`;
}
