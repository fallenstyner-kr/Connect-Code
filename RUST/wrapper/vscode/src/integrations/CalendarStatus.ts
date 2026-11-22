import type { ApiKeyStore } from "../config/SecretStore.js";
import type { ConnectSettings } from "../config/schema.js";

export type CalendarStatusCode = "disabled" | "missing_auth" | "configured";

export interface CalendarStatusResult {
  enabled: boolean;
  state: CalendarStatusCode;
  credentialRef: string;
  calendarId: string;
  provider: "google-calendar";
  message: string;
}

export const DEFAULT_CALENDAR_CREDENTIAL_REF = "CONNECT_CODE_GOOGLE_CALENDAR_CREDENTIALS";
export const DEFAULT_CALENDAR_ID = "primary";

export function calendarConfigStatus(settings: ConnectSettings): CalendarStatusResult {
  return statusResult(settings, settings.integrations.calendar.enabled ? "missing_auth" : "disabled", false);
}

export async function calendarStatus(settings: ConnectSettings, secrets?: ApiKeyStore): Promise<CalendarStatusResult> {
  if (!settings.integrations.calendar.enabled) return statusResult(settings, "disabled", false);
  const credentialRef = calendarCredentialRef(settings);
  const credential = await secrets?.getApiKey(credentialRef);
  return statusResult(settings, credential ? "configured" : "missing_auth", !!credential);
}

export function calendarCredentialRef(settings: ConnectSettings): string {
  return settings.integrations.calendar.credentialRef ?? DEFAULT_CALENDAR_CREDENTIAL_REF;
}

function statusResult(settings: ConnectSettings, state: CalendarStatusCode, hasCredential: boolean): CalendarStatusResult {
  const enabled = settings.integrations.calendar.enabled;
  const credentialRef = calendarCredentialRef(settings);
  const calendarId = settings.integrations.calendar.calendarId ?? DEFAULT_CALENDAR_ID;
  return {
    enabled,
    state,
    credentialRef,
    calendarId,
    provider: "google-calendar",
    message: messageFor(enabled, state, credentialRef, calendarId, hasCredential),
  };
}

function messageFor(enabled: boolean, state: CalendarStatusCode, credentialRef: string, calendarId: string, hasCredential: boolean): string {
  if (!enabled) return "Google Calendar integration is disabled.";
  if (state === "configured" && hasCredential) return `Google Calendar credentials are configured for calendar "${calendarId}".`;
  return `Google Calendar is enabled but credentials are missing. Configure secret ref "${credentialRef}".`;
}
