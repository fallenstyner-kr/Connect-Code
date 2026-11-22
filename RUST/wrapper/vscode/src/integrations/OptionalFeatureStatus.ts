import type { ConnectSettings } from "../config/schema.js";
import { agentUniversityConfigStatus } from "./AgentUniversityBridge.js";
import { calendarConfigStatus } from "./CalendarStatus.js";
import { grpcStatus } from "../grpc/GrpcHeadlessServer.js";
import { optionalUiFeatureStatusLines } from "../ui/OptionalUiFeatureStatus.js";
import { telegramConfigStatus } from "./TelegramBotStatus.js";
import { otelStatus } from "../telemetry/otel/OtelWrapper.js";
import { oauthConfigStatus } from "../auth/OAuthStatus.js";

export function optionalFeatureStatus(settings: ConnectSettings): string {
  return [
    grpcLine(settings),
    otelLine(settings),
    oauthLine(settings),
    `smartRouter: ${settings.smartRouter.enabled ? `enabled (${settings.smartRouter.candidateProfileIds.length} candidates)` : "disabled"}`,
    ...optionalUiFeatureStatusLines(settings),
    telegramLine(settings),
    calendarLine(settings),
    agentUniversityLine(settings),
    `termux: ${settings.optional.termux.enabled ? "enabled" : "disabled"}`,
    firecrawlLine(settings),
  ].join("\n");
}

function oauthLine(settings: ConnectSettings): string {
  const status = oauthConfigStatus(settings);
  if (status.state === "disabled") return "oauth: disabled";
  if (status.state === "unsupported_profile") return `oauth: enabled (unsupported profile ${status.profileId})`;
  if (status.state === "invalid_profile") return `oauth: enabled (invalid profile ${status.profileId})`;
  if (status.state === "refresh_failed") return "oauth: enabled (refresh failed)";
  return `oauth: enabled (access token ref: ${status.accessTokenRef}, profile: ${status.profileId})`;
}

function grpcLine(settings: ConnectSettings): string {
  const status = grpcStatus(settings);
  if (status.state === "disabled") return "grpc: disabled";
  if (status.state === "missing_dependency") return `grpc: enabled (missing optional dependency ${status.dependency.name})`;
  return `grpc: ${status.state} (${status.host}:${status.port})`;
}

function otelLine(settings: ConnectSettings): string {
  const status = otelStatus(settings);
  if (status.state === "disabled") return "otel: disabled";
  if (status.state === "missing_endpoint") return "otel: enabled (missing endpoint)";
  return "otel: enabled (endpoint configured)";
}

function telegramLine(settings: ConnectSettings): string {
  const status = telegramConfigStatus(settings);
  if (status.state === "disabled") return "telegram: disabled";
  if (status.state === "missing_chat_ids") return "telegram: enabled (missing chat IDs)";
  if (status.state === "invalid_profile") return `telegram: enabled (invalid profile ${status.profileId})`;
  return `telegram: enabled (token ref: ${status.tokenRef}, chats: ${status.allowedChatIds.length}, profile: ${status.profileId})`;
}

function calendarLine(settings: ConnectSettings): string {
  const status = calendarConfigStatus(settings);
  if (status.state === "disabled") return "calendar: disabled";
  return `calendar: enabled (credential ref: ${status.credentialRef}, calendar: ${status.calendarId})`;
}

function agentUniversityLine(settings: ConnectSettings): string {
  const status = agentUniversityConfigStatus(settings);
  if (status.state === "disabled") return "agentUniversity: disabled";
  if (status.state === "missing_endpoint") return "agentUniversity: enabled (missing endpoint)";
  return `agentUniversity: enabled (${status.endpoint})`;
}

function firecrawlLine(settings: ConnectSettings): string {
  if (!settings.optional.firecrawl.enabled) return "firecrawl: disabled";
  return settings.optional.firecrawl.apiKeyRef ? `firecrawl: enabled (api key ref: ${settings.optional.firecrawl.apiKeyRef})` : "firecrawl: enabled (missing api key ref)";
}
