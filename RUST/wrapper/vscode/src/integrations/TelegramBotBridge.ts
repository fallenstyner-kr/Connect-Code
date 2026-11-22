import type { ApiKeyStore } from "../config/SecretStore.js";
import type { ConnectSettings } from "../config/schema.js";
import { createRuntimeEnvironment } from "../engine/runtime/createRuntimeEnvironment.js";
import { FileSessionStore } from "../engine/runtime/Session.js";
import { isTelegramChatAllowed, resolveTelegramProfile, telegramStatus, type TelegramBotStatus } from "./TelegramBotStatus.js";

export type TelegramMessageState = "not_configured" | "forbidden_chat" | "delivered";

export interface TelegramIncomingTextOptions {
  settings: ConnectSettings;
  secrets: ApiKeyStore;
  workspaceRoot: string;
  chatId: string | number;
  text: string;
  sessionPath?: string;
  /**
   * 하위 에이전트 워커 진입점 — 호스트가 아는 경로를 그대로 받는다 (rv20-5). `resolveCliPath()` 는 작업 디렉터리의 `out/cli.js` 를
   * 더는 추측하지 않으므로(D-BUG-001), 넘기지 않으면 이 경로의 위임 도구가 "worker entry point not found" 로 끝난다.
   */
  cliPath?: string;
}

export interface TelegramIncomingTextResult {
  ok: boolean;
  state: TelegramMessageState;
  status: TelegramBotStatus;
  text?: string;
  stopReason?: string;
  message: string;
}

export async function runTelegramTextMessage(options: TelegramIncomingTextOptions): Promise<TelegramIncomingTextResult> {
  const status = await telegramStatus(options.settings, options.secrets);
  if (status.state !== "configured") {
    return { ok: false, state: "not_configured", status, message: status.message };
  }
  if (!isTelegramChatAllowed(options.settings, options.chatId)) {
    return { ok: false, state: "forbidden_chat", status, message: "Telegram chat ID is not allowed." };
  }
  const profile = resolveTelegramProfile(options.settings);
  if (!profile) {
    return { ok: false, state: "not_configured", status, message: status.message };
  }
  const settings = { ...options.settings, activeProfileId: profile.id };
  const sessions = new FileSessionStore(options.sessionPath);
  const session = await sessions.loadOrCreate(options.workspaceRoot, profile.id, settings.mode);
  const environment = await createRuntimeEnvironment({
    settings,
    secrets: options.secrets,
    workspaceRoot: options.workspaceRoot,
    session,
    ...(options.cliPath ? { cliPath: options.cliPath } : {}),
  });
  const chunks: string[] = [];
  const summary = await environment.runtime.run({ prompt: options.text, sessionId: session.id }, (event) => {
    if (event.type === "text-delta") chunks.push(event.text);
  });
  await sessions.save(session);
  return {
    ok: summary.success,
    state: "delivered",
    status,
    text: summary.text || chunks.join(""),
    stopReason: summary.stopReason,
    message: summary.success ? "Telegram message was handled through the shared runtime." : `Telegram runtime stopped: ${summary.stopReason}.`,
  };
}
