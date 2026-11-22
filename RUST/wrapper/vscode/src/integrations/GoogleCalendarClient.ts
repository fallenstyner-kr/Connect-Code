import type { ApiKeyStore } from "../config/SecretStore.js";
import type { ConnectSettings } from "../config/schema.js";
import { readBodyWithTimeout, safeFetch } from "../engine/net/SafeFetch.js";
import { calendarCredentialRef, DEFAULT_CALENDAR_ID } from "./CalendarStatus.js";

export interface GoogleCalendarEvent {
  id: string;
  summary: string;
  start?: string;
  end?: string;
  htmlLink?: string;
}

export class GoogleCalendarClient {
  constructor(private readonly baseUrl = "https://www.googleapis.com/calendar/v3") {}

  async listEvents(calendarId: string, accessToken: string, options: { maxResults?: number; timeMin?: string; timeMax?: string } = {}): Promise<GoogleCalendarEvent[]> {
    const url = new URL(`${this.baseUrl}/calendars/${encodeURIComponent(calendarId)}/events`);
    url.searchParams.set("singleEvents", "true");
    url.searchParams.set("orderBy", "startTime");
    url.searchParams.set("maxResults", String(Math.max(1, Math.min(50, options.maxResults ?? 10))));
    if (options.timeMin) url.searchParams.set("timeMin", options.timeMin);
    if (options.timeMax) url.searchParams.set("timeMax", options.timeMax);
    const response = await safeFetch(url.toString(), { headers: { authorization: `Bearer ${accessToken}` } });
    const text = await readBodyWithTimeout(response);
    if (!response.ok) throw new Error(`Google Calendar events failed: ${response.status} ${text.slice(0, 500)}`);
    return normalizeGoogleCalendarEvents(JSON.parse(text));
  }
}

export async function resolveGoogleCalendarAccessToken(settings: ConnectSettings, secrets?: ApiKeyStore): Promise<{ ref: string; value?: string }> {
  const ref = calendarCredentialRef(settings);
  const raw = await secrets?.getApiKey(ref);
  if (!raw) return { ref };
  return { ref, value: parseAccessToken(raw) };
}

export function googleCalendarId(settings: ConnectSettings): string {
  return settings.integrations.calendar.calendarId ?? DEFAULT_CALENDAR_ID;
}

export function normalizeGoogleCalendarEvents(value: unknown): GoogleCalendarEvent[] {
  const record = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  const items = Array.isArray(record.items) ? record.items : [];
  return items.map((item) => normalizeEvent(item)).filter((item): item is GoogleCalendarEvent => !!item);
}

function normalizeEvent(value: unknown): GoogleCalendarEvent | undefined {
  if (!value || typeof value !== "object") return undefined;
  const item = value as Record<string, unknown>;
  const id = stringValue(item.id);
  if (!id) return undefined;
  return {
    id,
    summary: stringValue(item.summary) ?? "(no title)",
    start: eventTime(item.start),
    end: eventTime(item.end),
    htmlLink: stringValue(item.htmlLink),
  };
}

function eventTime(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined;
  const record = value as Record<string, unknown>;
  return stringValue(record.dateTime) ?? stringValue(record.date);
}

function parseAccessToken(raw: string): string {
  try {
    const parsed = JSON.parse(raw) as { access_token?: unknown; token?: unknown };
    return stringValue(parsed.access_token) ?? stringValue(parsed.token) ?? raw;
  } catch {
    return raw;
  }
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}
