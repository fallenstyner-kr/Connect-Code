import type { ConnectSettings } from "../../config/schema.js";

export interface OtelSpan {
  name: string;
  attributes: Record<string, string | number | boolean>;
}

export type OtelStatusState = "disabled" | "missing_endpoint" | "configured";

export interface OtelStatus {
  enabled: boolean;
  state: OtelStatusState;
  message: string;
}

// Attribute keys matching these patterns are never emitted in spans.
// Prompts, file content, and secrets must not appear in telemetry by default.
const SENSITIVE_PATTERNS = [
  /prompt/i,
  /message/i,
  /content/i,
  /secret/i,
  /api[_-]?key/i,
  /token/i,
  /password/i,
  /file/i,
];

export function isSafeAttributeKey(key: string): boolean {
  return !SENSITIVE_PATTERNS.some((pattern) => pattern.test(key));
}

export function otelStatus(settings: ConnectSettings): OtelStatus {
  if (!settings.optional.otel.enabled) {
    return { enabled: false, state: "disabled", message: "OpenTelemetry is disabled." };
  }
  if (!settings.optional.otel.endpoint) {
    return { enabled: true, state: "missing_endpoint", message: "OpenTelemetry is enabled but no endpoint is configured." };
  }
  return { enabled: true, state: "configured", message: "OpenTelemetry endpoint is configured." };
}

export function otelStatusText(status: OtelStatus): string {
  return `otel: ${status.state} - ${status.message}`;
}

export class OtelWrapper {
  private readonly spans: OtelSpan[] = [];

  constructor(private readonly settings: ConnectSettings) {}

  isEnabled(): boolean {
    return otelStatus(this.settings).state === "configured";
  }

  status(): string {
    return otelStatusText(otelStatus(this.settings));
  }

  // Returns a privacy-safe span. Only safe scalar metadata is allowed.
  // Callers must not pass prompts, file content, API keys, or user messages.
  span(name: string, safeAttributes: Record<string, string | number | boolean> = {}): OtelSpan {
    const filtered: Record<string, string | number | boolean> = {};
    for (const [key, value] of Object.entries(safeAttributes)) {
      if (isSafeAttributeKey(key)) filtered[key] = value;
    }
    return { name, attributes: filtered };
  }

  recordSpan(name: string, safeAttributes: Record<string, string | number | boolean> = {}): OtelSpan {
    const span = this.span(name, safeAttributes);
    if (this.isEnabled()) this.spans.push(span);
    return span;
  }

  recordedSpans(): OtelSpan[] {
    return this.spans.map((span) => ({ name: span.name, attributes: { ...span.attributes } }));
  }
}
