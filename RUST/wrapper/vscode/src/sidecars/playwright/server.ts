/**
 * Browser automation MCP server (GUI_Plan 45 S4).
 *
 * ## Why first-party rather than bundling `@playwright/mcp`
 *
 * The same reason the filesystem server is first-party. `McpCapabilityPolicy`
 * already pins this server's tool inventory — eleven allowed names plus three
 * hard denies (`browser_file_upload`, `browser_evaluate`, `browser_install`) —
 * and `classifyMcpCall` fails closed on anything outside it. Bundling upstream
 * would mean shipping the denied tools and then refusing them at the bridge, so
 * the boundary would live in a policy table that a future upstream rename can
 * slip past. Here it is structural: the three denied tools **do not exist**.
 *
 * The tool *names* deliberately match upstream, so the pinned policy applies
 * unchanged and swapping in the upstream sidecar later does not rename tools out
 * from under a model or a saved conversation.
 *
 * ## Why no browser ships with it
 *
 * Playwright's registry wants a pinned revision fetched by `browser_install`,
 * which Plan 43 §7.5 forbids and which would add ~300 MB to a 445 MB installer.
 * `BrowserExecutable` resolves a Chromium-family browser the machine already has
 * — measured: a bundled `playwright-core` drives system Edge through
 * `executablePath` with no registry download.
 *
 * `playwright-core` itself is bundled into this file, and it reads two data files
 * from its package root at run time (`browsers.json`, `package.json`). The build
 * copies both next to the artifact; see `runtimeAssets` in
 * `scripts/prepare-builtin-mcp.mjs` for why that is not the "sibling modules at
 * run time" failure §2.2 forbids.
 *
 * ## 로그 계약
 *
 * 이 서버는 자체 실행 로그를 남기지 않는다. 호스트가 `McpBridgeTools` 계측으로
 * 도구 호출을 `detail` 레벨에 기록하고, 이 프로세스의 stdout은 프로토콜 전용이다.
 * 진단이 필요한 실패는 도구 결과 문자열로 돌려준다 — URL과 선택자는 사용자 입력이라
 * 그대로 싣지 않고, 거절 사유는 호스트·포트 없이 분류만 말한다.
 */

import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { chromium, type Browser, type ConsoleMessage, type Page } from "playwright-core";
import {
  BROWSER_ALLOW_LOOPBACK_ENV,
  BROWSER_EXECUTABLE_ENV,
  BROWSER_HEADLESS_ENV,
  resolveBrowserExecutable,
  resolveBrowserUrl,
} from "../../engine/mcp/BrowserExecutable.js";
import { findWorkspaceDataDir, statePathsForDataDir } from "../../engine/runtime/WorkspaceDataPaths.js";
import { virtualDataPath } from "../../engine/tools/impls/workspacePathGuard.js";

const PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/*
 * Screenshots land in this workspace's central data folder, `<data>/workspaces/<slug>-<key>/browser/<session>/` (1.8.0 S5,
 * decision 5) — never in the workspace. The host hands the data folder over (`configurePlaywrightServer({ dataDir })` in process,
 * `CONNECT_CODE_WORKSPACE_DATA_DIR` for a child); a client that gives neither gets the resolver's answer for `roots[0]`. The tool
 * result names the file `connect-data:browser/<session>/NN.png`, which read_media_file opens through the read-only exception.
 */

const DEFAULT_ACTION_TIMEOUT_MS = 15_000;
const MAX_ACTION_TIMEOUT_MS = 120_000;
const NAVIGATION_TIMEOUT_MS = 45_000;
/**
 * Close the browser after this long with no tool call.
 *
 * A launched Chromium is a real OS process holding real memory. Without this it
 * would survive for the lifetime of the host — the agent has no "I am done
 * browsing" signal, so the server cannot wait to be told.
 */
const IDLE_SHUTDOWN_MS = 5 * 60_000;

/** Ring-buffer bounds: a busy page produces these without limit. */
const MAX_CONSOLE_MESSAGES = 200;
const MAX_NETWORK_REQUESTS = 200;
/** A full snapshot of a large application page runs to megabytes of text. */
const MAX_SNAPSHOT_CHARS = 60_000;
const MAX_TEXT_INPUT_CHARS = 10_000;
const MAX_SCREENSHOTS_PER_SESSION = 50;

interface JsonRpcMessage {
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: unknown;
}

type Emit = (message: Record<string, unknown>) => void;

let emit: Emit = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);

export function setPlaywrightServerEmit(next: Emit): void {
  emit = next;
}

let roots: string[] = [];
let nextId = 1;
const pendingServerRequests = new Map<string | number, (value: unknown) => void>();

/** Live browser state. Absent until the first navigation. */
let browser: Browser | undefined;
let page: Page | undefined;
let idleTimer: NodeJS.Timeout | undefined;
let screenshotCount = 0;
let sessionId = "";
const consoleMessages: string[] = [];
const networkRequests: string[] = [];

/**
 * Seam for tests.
 *
 * A test drives a real bundled Chromium through this only when one is present;
 * the launcher is swappable so the protocol, policy, and output-path rules can be
 * verified without a browser at all — those are the parts that carry the
 * boundary, and tying them to an installed browser would mean they ran nowhere.
 */
export type BrowserLauncher = (options: { executablePath: string; headless: boolean }) => Promise<Browser>;

let launchBrowser: BrowserLauncher = async ({ executablePath, headless }) =>
  chromium.launch({ executablePath, headless });

export function setPlaywrightServerLauncher(next: BrowserLauncher | undefined): void {
  launchBrowser = next ?? (async ({ executablePath, headless }) => chromium.launch({ executablePath, headless }));
}

export async function resetPlaywrightServerState(): Promise<void> {
  await closeBrowser();
  roots = [];
  nextId = 1;
  screenshotCount = 0;
  sessionId = "";
  consoleMessages.length = 0;
  networkRequests.length = 0;
  pendingServerRequests.clear();
}

function send(message: Record<string, unknown>): void {
  emit(message);
}

function reply(id: unknown, result: unknown): void {
  send({ jsonrpc: "2.0", id, result });
}

/** MCP tool errors are a result with `isError`, not a JSON-RPC error. */
function toolError(id: unknown, message: string): void {
  reply(id, { content: [{ type: "text", text: message }], isError: true });
}

function ok(id: unknown, payload: unknown): void {
  reply(id, { content: [{ type: "text", text: typeof payload === "string" ? payload : JSON.stringify(payload) }], isError: false });
}

function askClient(method: string, params: Record<string, unknown>): Promise<unknown> {
  const id = `srv-${nextId++}`;
  return new Promise((resolve) => {
    pendingServerRequests.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params });
    setTimeout(() => {
      if (pendingServerRequests.delete(id)) resolve(undefined);
    }, 5_000).unref?.();
  });
}

async function refreshRoots(): Promise<void> {
  const answer = await askClient("roots/list", {});
  const list = (answer as { roots?: unknown })?.roots;
  if (!Array.isArray(list)) return;
  const resolved: string[] = [];
  for (const entry of list) {
    const uri = (entry as { uri?: unknown })?.uri;
    if (typeof uri !== "string" || !uri.startsWith("file://")) continue;
    try {
      const url = new URL(uri);
      resolved.push(decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1"));
    } catch {
      // A root that cannot be parsed is skipped; the tool call says what was refused.
    }
  }
  roots = resolved;
}

function workspaceRoot(): string {
  if (roots.length === 0) throw new Error("No workspace root is available to this server.");
  return roots[0]!;
}

// ---------------------------------------------------------------------------
// browser lifecycle
// ---------------------------------------------------------------------------

/**
 * Settings this server needs, and the two ways they arrive.
 *
 * A child process is handed them in the environment; the in-process route cannot
 * be, because it shares the host's environment and setting variables there would
 * leak into everything else the host spawns. So the host calls
 * `configurePlaywrightServer` instead — the same split `configureComfyUiServer`
 * uses, applied on reset so a settings change between sessions reaches the
 * module every session shares.
 */
export interface PlaywrightServerConfig {
  executablePath?: string;
  headless?: boolean;
  allowLoopback?: boolean;
  /** This workspace's central data folder (absolute), computed by the host's resolver. Screenshots go under its `browser/`. */
  dataDir?: string;
}

let config: PlaywrightServerConfig = {};

export function configurePlaywrightServer(next: PlaywrightServerConfig): void {
  config = { ...next };
}

// The repo convention: only the exact string "true" is true.
function envFlag(name: string): boolean {
  return process.env[name] === "true";
}

function configuredExecutable(): string {
  return (config.executablePath ?? process.env[BROWSER_EXECUTABLE_ENV] ?? "").trim();
}

function configuredHeadless(): boolean {
  if (config.headless !== undefined) return config.headless;
  // Absent means headless: a window appearing without being asked for is worse
  // than one not appearing when it was.
  return process.env[BROWSER_HEADLESS_ENV] === undefined || envFlag(BROWSER_HEADLESS_ENV);
}

function configuredAllowLoopback(): boolean {
  return config.allowLoopback ?? envFlag(BROWSER_ALLOW_LOOPBACK_ENV);
}

function touchIdleTimer(): void {
  if (idleTimer) clearTimeout(idleTimer);
  idleTimer = setTimeout(() => { void closeBrowser(); }, IDLE_SHUTDOWN_MS);
  idleTimer.unref?.();
}

async function closeBrowser(): Promise<void> {
  if (idleTimer) { clearTimeout(idleTimer); idleTimer = undefined; }
  const current = browser;
  browser = undefined;
  page = undefined;
  // Never let a close failure surface as a tool error: the caller's action already
  // finished, and a browser that will not close is the host's problem to log.
  await current?.close().catch(() => undefined);
}

/**
 * Re-validate the executable the host resolved.
 *
 * The host has already run `resolveBrowserExecutable` and passed the answer in
 * the environment, so this is defence in depth rather than the decision — but it
 * is the same function, so the two cannot disagree, and the sidecar never
 * launches a path that only an environment variable vouched for.
 */
function resolveExecutable(): { ok: true; executablePath: string } | { ok: false; reason: string } {
  const configured = configuredExecutable();
  if (configured.length === 0) {
    return { ok: false, reason: "Browser tools are not available: no browser has been configured or found on this machine." };
  }
  const resolution = resolveBrowserExecutable({ enabled: true, configured });
  return resolution.ok ? { ok: true, executablePath: resolution.executablePath } : { ok: false, reason: resolution.reason };
}

async function ensurePage(): Promise<Page> {
  touchIdleTimer();
  if (page && !page.isClosed()) return page;

  const executable = resolveExecutable();
  if (!executable.ok) throw new Error(executable.reason);

  if (!browser) {
    browser = await launchBrowser({ executablePath: executable.executablePath, headless: configuredHeadless() });
    sessionId = `s-${Date.now().toString(36)}`;
  }
  const created = await browser.newPage();
  created.setDefaultTimeout(DEFAULT_ACTION_TIMEOUT_MS);

  created.on("console", (message: ConsoleMessage) => {
    // Text only. A console argument can be an arbitrary object graph, and this
    // string reaches the model's context.
    if (consoleMessages.length >= MAX_CONSOLE_MESSAGES) consoleMessages.shift();
    consoleMessages.push(`[${message.type()}] ${message.text().slice(0, 2_000)}`);
  });
  created.on("requestfinished", (request) => {
    if (networkRequests.length >= MAX_NETWORK_REQUESTS) networkRequests.shift();
    networkRequests.push(`${request.method()} ${request.url().slice(0, 500)}`);
  });
  created.on("requestfailed", (request) => {
    if (networkRequests.length >= MAX_NETWORK_REQUESTS) networkRequests.shift();
    networkRequests.push(`${request.method()} ${request.url().slice(0, 500)} — failed`);
  });

  page = created;
  return created;
}

/** The page, or a refusal naming what to do — never a launch as a side effect of reading. */
function requirePage(): Page {
  if (!page || page.isClosed()) {
    throw new Error("No page is open. Call 'browser_navigate' first.");
  }
  touchIdleTimer();
  return page;
}

function actionTimeout(raw: unknown): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return DEFAULT_ACTION_TIMEOUT_MS;
  return Math.min(MAX_ACTION_TIMEOUT_MS, Math.max(1_000, Math.floor(raw)));
}

function requireSelector(raw: unknown): string {
  if (typeof raw !== "string" || raw.trim().length === 0) throw new Error("A 'selector' argument is required.");
  if (raw.length > 1_000) throw new Error("The selector is too long.");
  return raw;
}

// ---------------------------------------------------------------------------
// tools
// ---------------------------------------------------------------------------

const SELECTOR_HELP = "A Playwright selector: CSS ('#submit'), text ('text=Sign in'), or role ('role=button[name=\"Save\"]').";

/**
 * The inventory, matching `McpCapabilityPolicy`'s pinned names exactly.
 *
 * `browser_file_upload`, `browser_evaluate`, and `browser_install` are absent on
 * purpose — the policy denies all three, and a tool that does not exist cannot be
 * re-enabled by editing a policy table.
 */
const TOOLS = [
  {
    name: "browser_navigate",
    description: "Open a URL in the browser. Launches the browser on first use.",
    inputSchema: { type: "object", properties: { url: { type: "string", description: "An http:// or https:// URL." } }, required: ["url"] },
  },
  {
    name: "browser_navigate_back",
    description: "Go back one entry in the browser history.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "browser_snapshot",
    description: "Return an accessibility snapshot of the current page — the structure a screen reader would report. Prefer this over a screenshot for reading a page.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "browser_take_screenshot",
    description: "Save a PNG screenshot in the app's data folder (not the workspace) and return its read-only path (connect-data:browser/…), which read_media_file can open.",
    inputSchema: {
      type: "object",
      properties: { fullPage: { type: "boolean", description: "Capture the whole scrollable page rather than the viewport." } },
    },
  },
  {
    name: "browser_click",
    description: "Click the first element matching a selector.",
    inputSchema: {
      type: "object",
      properties: { selector: { type: "string", description: SELECTOR_HELP }, timeoutMs: { type: "number" } },
      required: ["selector"],
    },
  },
  {
    name: "browser_type",
    description: "Type text into the first element matching a selector, replacing what is there.",
    inputSchema: {
      type: "object",
      properties: {
        selector: { type: "string", description: SELECTOR_HELP },
        text: { type: "string" },
        submit: { type: "boolean", description: "Press Enter afterwards." },
        timeoutMs: { type: "number" },
      },
      required: ["selector", "text"],
    },
  },
  {
    name: "browser_select_option",
    description: "Select one or more options in a <select> element.",
    inputSchema: {
      type: "object",
      properties: {
        selector: { type: "string", description: SELECTOR_HELP },
        values: { type: "array", items: { type: "string" }, description: "Option values to select." },
        timeoutMs: { type: "number" },
      },
      required: ["selector", "values"],
    },
  },
  {
    name: "browser_press_key",
    description: "Press a single key, e.g. 'Enter', 'Escape', 'ArrowDown'.",
    inputSchema: { type: "object", properties: { key: { type: "string" } }, required: ["key"] },
  },
  {
    name: "browser_wait_for",
    description: "Wait for text to appear on the page, or for a fixed delay.",
    inputSchema: {
      type: "object",
      properties: {
        text: { type: "string", description: "Text to wait for." },
        timeoutMs: { type: "number" },
      },
    },
  },
  {
    name: "browser_console_messages",
    description: "Return console output collected since the browser opened.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "browser_network_requests",
    description: "Return network requests collected since the browser opened.",
    inputSchema: { type: "object", properties: {} },
  },
];

async function saveScreenshot(bytes: Uint8Array): Promise<string> {
  if (screenshotCount >= MAX_SCREENSHOTS_PER_SESSION) {
    throw new Error(`This session has already saved ${MAX_SCREENSHOTS_PER_SESSION} screenshots.`);
  }
  screenshotCount += 1;
  const session = sessionId || "s-0";
  const dir = path.join(await browserOutputDir(), session);
  const name = `${String(screenshotCount).padStart(2, "0")}.png`;
  try {
    await mkdir(dir, { recursive: true });
    await writeFile(path.join(dir, name), bytes);
  } catch (error) {
    // The fs message carries the absolute path (account name); keep the code only.
    throw new Error(`The screenshot could not be saved (${(error as { code?: string }).code ?? "UNKNOWN"}).`);
  }
  // A virtual path, never absolute: the absolute form carries the account name
  // into the model's context and the support bundle.
  return virtualDataPath("browser", session, name);
}

/** `<data dir>/browser` — the host's folder when it gave one, else the resolver's for the first root. Never the workspace. */
async function browserOutputDir(): Promise<string> {
  const given = config.dataDir;
  if (given && path.isAbsolute(given)) return statePathsForDataDir(given).browser;
  return statePathsForDataDir((await findWorkspaceDataDir(workspaceRoot())).dir).browser;
}

async function callTool(id: unknown, name: string, args: Record<string, unknown>): Promise<void> {
  try {
    if (name === "browser_navigate") {
      const target = resolveBrowserUrl(args.url, configuredAllowLoopback());
      if (!target.ok) return toolError(id, target.reason);
      const current = await ensurePage();
      const response = await current.goto(target.url, { timeout: NAVIGATION_TIMEOUT_MS, waitUntil: "domcontentloaded" });
      return ok(id, { url: current.url(), status: response?.status() ?? null, title: await current.title() });
    }

    if (name === "browser_navigate_back") {
      const current = requirePage();
      const response = await current.goBack({ timeout: NAVIGATION_TIMEOUT_MS, waitUntil: "domcontentloaded" });
      if (!response) return toolError(id, "There is no previous page in this browser's history.");
      return ok(id, { url: current.url(), title: await current.title() });
    }

    if (name === "browser_snapshot") {
      const current = requirePage();
      const snapshot = await current.locator("body").ariaSnapshot({ timeout: DEFAULT_ACTION_TIMEOUT_MS });
      const truncated = snapshot.length > MAX_SNAPSHOT_CHARS;
      // Say so rather than returning a shortened tree that reads as the whole page.
      return ok(id, {
        url: current.url(),
        truncated,
        snapshot: truncated ? `${snapshot.slice(0, MAX_SNAPSHOT_CHARS)}\n… truncated at ${MAX_SNAPSHOT_CHARS} characters` : snapshot,
      });
    }

    if (name === "browser_take_screenshot") {
      const current = requirePage();
      const bytes = await current.screenshot({ fullPage: args.fullPage === true, type: "png" });
      return ok(id, { path: await saveScreenshot(bytes), url: current.url() });
    }

    if (name === "browser_click") {
      const current = requirePage();
      await current.locator(requireSelector(args.selector)).first().click({ timeout: actionTimeout(args.timeoutMs) });
      return ok(id, { clicked: true, url: current.url() });
    }

    if (name === "browser_type") {
      const current = requirePage();
      const text = typeof args.text === "string" ? args.text : "";
      if (text.length > MAX_TEXT_INPUT_CHARS) return toolError(id, `The text is longer than the ${MAX_TEXT_INPUT_CHARS}-character limit.`);
      const locator = current.locator(requireSelector(args.selector)).first();
      await locator.fill(text, { timeout: actionTimeout(args.timeoutMs) });
      if (args.submit === true) await locator.press("Enter", { timeout: actionTimeout(args.timeoutMs) });
      return ok(id, { typed: true, submitted: args.submit === true, url: current.url() });
    }

    if (name === "browser_select_option") {
      const current = requirePage();
      const values = Array.isArray(args.values) ? args.values.filter((value): value is string => typeof value === "string") : [];
      if (values.length === 0) return toolError(id, "A non-empty 'values' array is required.");
      const selected = await current.locator(requireSelector(args.selector)).first()
        .selectOption(values, { timeout: actionTimeout(args.timeoutMs) });
      return ok(id, { selected });
    }

    if (name === "browser_press_key") {
      const current = requirePage();
      if (typeof args.key !== "string" || args.key.length === 0 || args.key.length > 40) {
        return toolError(id, "A 'key' argument is required, e.g. 'Enter'.");
      }
      await current.keyboard.press(args.key);
      return ok(id, { pressed: args.key, url: current.url() });
    }

    if (name === "browser_wait_for") {
      const current = requirePage();
      const timeout = actionTimeout(args.timeoutMs);
      if (typeof args.text === "string" && args.text.length > 0) {
        await current.getByText(args.text).first().waitFor({ state: "visible", timeout });
        return ok(id, { found: true, url: current.url() });
      }
      await current.waitForTimeout(Math.min(timeout, 30_000));
      return ok(id, { waited: true, url: current.url() });
    }

    if (name === "browser_console_messages") return ok(id, { messages: consoleMessages });
    if (name === "browser_network_requests") return ok(id, { requests: networkRequests });

    return toolError(id, `Unknown tool: ${name}`);
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "The tool call failed.");
  }
}

export async function handlePlaywrightServerMessage(message: JsonRpcMessage): Promise<void> {
  if (message.method === undefined && message.id !== undefined && message.id !== null) {
    const resolve = pendingServerRequests.get(message.id);
    if (resolve) {
      pendingServerRequests.delete(message.id);
      resolve(message.result);
      return;
    }
  }

  const { id, method, params } = message;

  if (method === "initialize") {
    const requested = (params as { protocolVersion?: unknown })?.protocolVersion;
    const agreed = typeof requested === "string" && PROTOCOL_VERSIONS.includes(requested) ? requested : PROTOCOL_VERSIONS[0];
    return reply(id, {
      protocolVersion: agreed,
      capabilities: { tools: {} },
      serverInfo: { name: "connect-local-browser", version: "1.0.0" },
    });
  }

  if (method === "notifications/initialized" || method === "notifications/roots/list_changed") {
    await refreshRoots();
    return;
  }

  if (method === "tools/list") return reply(id, { tools: TOOLS });

  if (method === "tools/call") {
    const name = (params as { name?: unknown })?.name;
    const args = ((params as { arguments?: unknown })?.arguments ?? {}) as Record<string, unknown>;
    if (typeof name !== "string") return toolError(id, "A tool name is required.");
    if (roots.length === 0) await refreshRoots();
    return callTool(id, name, args);
  }

  if (method === "notifications/cancelled") return;

  // A client that goes away must not leave a browser running.
  if (method === "shutdown") {
    await closeBrowser();
    if (id !== undefined && id !== null) reply(id, {});
    return;
  }

  if (id !== undefined && id !== null) {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${String(method)}` } });
  }
}

export function startPlaywrightServerStdio(): void {
  const { createInterface } = require("node:readline") as typeof import("node:readline");
  const reader = createInterface({ input: process.stdin });
  reader.on("line", (line: string) => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch {
      return;
    }
    const messages = Array.isArray(parsed) ? parsed : [parsed];
    for (const message of messages) {
      if (message && typeof message === "object") void handlePlaywrightServerMessage(message as JsonRpcMessage);
    }
  });
  /*
   * stdin closing means the host is gone, and a Chromium left running would be
   * orphaned — it is a separate OS process that does not die with its parent.
   *
   * Listened for on stdin rather than on the reader: this repo's `readline` type
   * shim declares only the `line` event, and casting around a shim to reach an
   * event is how a typo becomes a listener that never fires.
   */
  process.stdin.on("end", () => {
    void closeBrowser().then(() => process.exit(0));
  });
}

if ((require as unknown as { main?: unknown }).main === module) startPlaywrightServerStdio();
