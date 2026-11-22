import type { ApiKeyStore } from "../config/SecretStore.js";
import type { ConnectSettings, ServerProfile } from "../config/schema.js";

export const DEFAULT_TELEGRAM_TOKEN_REF = "CONNECT_CODE_TELEGRAM_BOT_TOKEN";

export type TelegramBotState = "disabled" | "missing_chat_ids" | "missing_token" | "invalid_profile" | "configured";

export interface TelegramBotStatus {
  enabled: boolean;
  state: TelegramBotState;
  tokenRef?: string;
  allowedChatIds: string[];
  profileId: string;
  message: string;
}

export function telegramConfigStatus(settings: ConnectSettings): TelegramBotStatus {
  return buildTelegramStatus(settings, false);
}

export async function telegramStatus(settings: ConnectSettings, secrets?: ApiKeyStore): Promise<TelegramBotStatus> {
  const status = buildTelegramStatus(settings, true);
  if (status.state !== "configured") return status;
  const token = secrets ? await secrets.getApiKey(status.tokenRef ?? DEFAULT_TELEGRAM_TOKEN_REF) : undefined;
  if (!token) {
    return {
      ...status,
      state: "missing_token",
      message: `Telegram bot token is missing from secret ref ${status.tokenRef}.`,
    };
  }
  return status;
}

export function telegramStatusText(status: TelegramBotStatus): string {
  return `telegram: ${status.state} - ${status.message}`;
}

export function isTelegramChatAllowed(settings: ConnectSettings, chatId: string | number): boolean {
  const normalized = normalizeChatId(chatId);
  const numeric = Number(normalized);
  return settings.optional.telegram.allowedChatIds
    .map(normalizeChatId)
    .some((allowed) => allowed === normalized || (Number.isFinite(numeric) && Number(allowed) === numeric));
}

export function resolveTelegramProfile(settings: ConnectSettings): ServerProfile | undefined {
  const profileId = settings.optional.telegram.profileId ?? settings.activeProfileId;
  return settings.profiles.find((profile) => profile.id === profileId);
}

function buildTelegramStatus(settings: ConnectSettings, authChecked: boolean): TelegramBotStatus {
  const config = settings.optional.telegram;
  const tokenRef = config.tokenRef ?? DEFAULT_TELEGRAM_TOKEN_REF;
  const profileId = config.profileId ?? settings.activeProfileId;
  const allowedChatIds = config.allowedChatIds.map(normalizeChatId).filter(Boolean);
  if (!config.enabled) {
    return {
      enabled: false,
      state: "disabled",
      tokenRef,
      allowedChatIds,
      profileId,
      message: "Telegram bot integration is disabled.",
    };
  }
  if (!settings.profiles.some((profile) => profile.id === profileId)) {
    return {
      enabled: true,
      state: "invalid_profile",
      tokenRef,
      allowedChatIds,
      profileId,
      message: `Telegram profile ${profileId} is not configured.`,
    };
  }
  if (allowedChatIds.length === 0) {
    return {
      enabled: true,
      state: "missing_chat_ids",
      tokenRef,
      allowedChatIds,
      profileId,
      message: "Telegram bot requires at least one allowed chat ID.",
    };
  }
  return {
    enabled: true,
    state: "configured",
    tokenRef,
    allowedChatIds,
    profileId,
    message: authChecked
      ? `Telegram bot is configured for profile ${profileId} with ${allowedChatIds.length} allowed chat ID(s).`
      : `Telegram bot is enabled for profile ${profileId}; token secret is checked by /doctor or /telegram status.`,
  };
}

function normalizeChatId(value: string | number): string {
  return String(value).trim().replace(/^\+/, "");
}
