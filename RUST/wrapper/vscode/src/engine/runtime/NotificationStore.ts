import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { withFileLock } from "./AtomicFile.js";
import { resolveLogsDir } from "./ExecutionLogStore.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 56 §5 — file-callback notification sink: an append-only local log of lifecycle events. External
 * channels (Telegram/Discord/Slack) require secrets/network and are opt-in elsewhere; this is the
 * always-available local sink that the runtime and CLI can both write to and read back.
 */
export const NOTIFICATION_EVENTS = [
  "session-end",
  "workflow-complete",
  "permission-blocked",
  "rate-limit-wait",
  "background-task-complete",
] as const;
export type NotificationEvent = (typeof NOTIFICATION_EVENTS)[number];

export interface NotificationEntry {
  ts: string;
  event: string;
  message: string;
  tags?: string[];
}

export class NotificationStore {
  constructor(private workspaceRoot: string) {}

  // Plan 65 (RB-1): notifications are a LOG, so they live under the unified log root alongside the
  // execution log instead of `.connect-code/omc/`. Reads fall back to the pre-Plan-65 omc path so
  // history written by older versions is still visible.
  private file(): string {
    return path.join(resolveLogsDir(this.workspaceRoot), "notifications.log");
  }

  // 1.8.0 S3a: pre-Plan-65 위치(`omc/notifications.log`)의 읽기 호환은 **중앙 데이터 폴더의 `omc/`** 를 본다 — 이주(S2)가 작업공간의
  // `.connect-code/omc/` 를 그대로 복사해 두므로 예전 기록은 거기 있다. 작업공간의 사본은 더 읽지 않는다. (`file()` 의 로그 폴더는 S4 몫.)
  private legacyFile(): string {
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "notifications.log");
  }

  async record(event: string, message: string, tags?: string[]): Promise<NotificationEntry> {
    const entry: NotificationEntry = { ts: new Date().toISOString(), event, message, tags: tags?.length ? tags : undefined };
    const file = this.file();
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(path.dirname(file), { recursive: true });
      const existing = existsSync(file) ? await readFile(file, "utf8") : "";
      await writeFile(file, `${existing}${JSON.stringify(entry)}\n`, "utf8");
    });
    return entry;
  }

  async read(limit?: number): Promise<NotificationEntry[]> {
    const file = existsSync(this.file()) ? this.file() : this.legacyFile();
    if (!existsSync(file)) return [];
    const entries = (await readFile(file, "utf8"))
      .split("\n")
      .filter((l) => l.trim().length > 0)
      .map((l) => JSON.parse(l) as NotificationEntry);
    return limit && limit > 0 ? entries.slice(-limit) : entries;
  }

  async clear(): Promise<void> {
    // Clear both the current and legacy locations so old omc-path history is not resurrected by the
    // read() fallback after a clear. Skip a location that does not exist so clear() never creates an
    // empty omc/ directory just to truncate a file that was never there.
    for (const file of [this.file(), this.legacyFile()]) {
      if (!existsSync(file)) continue;
      await withFileLock(`${file}.lock`, async () => {
        if (existsSync(file)) await writeFile(file, "", "utf8");
      });
    }
  }
}

export interface NotificationChannelConfig {
  discord?: { enabled: boolean; webhookRef?: string };
  slack?: { enabled: boolean; webhookRef?: string };
}

/** Minimal webhook transport result (a subset of fetch Response) so callers can inject a stub. */
export interface WebhookPostResult {
  ok: boolean;
  status: number;
}

export interface NotificationDispatchDeps {
  /** Resolves a webhookRef to an actual URL (e.g. from the secret store). */
  resolveWebhook?: (ref: string) => Promise<string | undefined> | string | undefined;
  /** POST transport; defaults to SafeFetch (SSRF-guarded). Injectable for tests. */
  post?: (url: string, body: unknown) => Promise<WebhookPostResult>;
}

/** Per-channel JSON body shape: Discord uses `content`, Slack uses `text`. */
function webhookBody(channel: "discord" | "slack", message: string): Record<string, string> {
  return channel === "discord" ? { content: message } : { text: message };
}

/**
 * Plan 56 §5 — unified notification dispatch. The local file callback always fires; external channels
 * (discord/slack) are opt-in: enabled+configured channels POST to their webhook (via SafeFetch, SSRF
 * guard preserved), enabled-but-unconfigured channels degrade with a clear note, disabled channels are
 * skipped. The transport is injectable so delivery is deterministically testable.
 */
export async function dispatchNotification(
  workspaceRoot: string,
  channels: NotificationChannelConfig | undefined,
  event: string,
  message: string,
  deps: NotificationDispatchDeps = {},
): Promise<string[]> {
  const results: string[] = [];
  await new NotificationStore(workspaceRoot).record(event, message);
  results.push("file: recorded");

  const post = deps.post ?? (async (url: string, body: unknown): Promise<WebhookPostResult> => {
    const { safeFetch } = await import("../net/SafeFetch.js");
    const res = await safeFetch(url, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    return { ok: res.ok, status: res.status };
  });

  for (const name of ["discord", "slack"] as const) {
    const ch = channels?.[name];
    if (!ch?.enabled) continue;
    if (!ch.webhookRef) {
      results.push(`${name}: enabled but no webhook configured (skipped)`);
      continue;
    }
    const url = await deps.resolveWebhook?.(ch.webhookRef);
    if (!url) {
      results.push(`${name}: webhook ref unresolved (skipped)`);
      continue;
    }
    try {
      const res = await post(url, webhookBody(name, `[${event}] ${message}`));
      results.push(res.ok ? `${name}: delivered (status ${res.status})` : `${name}: delivery failed (status ${res.status})`);
    } catch (error) {
      results.push(`${name}: delivery error (${(error as Error).message})`);
    }
  }
  return results;
}
