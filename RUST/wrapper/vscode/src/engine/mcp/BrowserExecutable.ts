/**
 * Which browser the Playwright sidecar may drive, and where it may point it
 * (GUI_Plan 45 S4).
 *
 * ## No bundled browser
 *
 * Playwright's own registry wants a pinned browser revision (~300 MB) fetched by
 * `browser_install`, which Plan 43 §7.5 forbids — a managed server that downloads
 * an executable at run time defeats the point of a pinned, hash-verified catalog.
 * The same judgement ComfyUI got applies here: drive something the user already
 * has. Every Windows machine ships Edge, and `chromium.launch({ executablePath })`
 * takes any Chromium-family binary.
 *
 * This also closes a real gap rather than adding a setting. `tools.browser.executablePath`
 * has existed since GUI_Plan 43 and its registry description says so out loud:
 * "[미구현 — GUI_Plan 43 Phase 4] 아직 어떤 호스트도 브라우저 도구를 등록하지 않으므로
 * 이 값은 저장만 되고 읽히지 않습니다." AGENTS §8.3.3 names that shape — a setting
 * that saves and is never read — as a defect. This module is the reader.
 *
 * ## Two separate questions
 *
 * *What may be launched* and *where it may navigate* are both here because both
 * are "what the browser opt-in actually permits", and because the host and the
 * sidecar must answer them identically — the sidecar is bundled from this same
 * source, so there is one implementation rather than a copy that drifts.
 */

/**
 * How the resolved executable reaches the sidecar.
 *
 * Not via `args`, for the reason `COMFYUI_ENDPOINT_ENV` records: `validateServer`
 * pins a managed entry's `command`, `url`, and zone against the catalog but not
 * its `args`, so a workspace-scoped settings file could append its own — here
 * that would be an arbitrary executable path, which is precisely what the
 * validation below exists to refuse.
 */
export const BROWSER_EXECUTABLE_ENV = "CONNECT_BROWSER_EXECUTABLE";
export const BROWSER_HEADLESS_ENV = "CONNECT_BROWSER_HEADLESS";
export const BROWSER_ALLOW_LOOPBACK_ENV = "CONNECT_BROWSER_ALLOW_LOOPBACK";

/**
 * Why the browser could not be resolved, as a code (9회차 A-2).
 *
 * `reason` stays the English sentence every host prints today; this rides alongside so a host with
 * its own language can say the same thing in it. The desktop diagnostics screen showed that raw
 * sentence in an otherwise Korean UI — and the fix is not to translate it here, because the CLI and
 * VSIX want the English. Carry the classification and let the reader choose the words.
 */
export type BrowserUnavailableCode = "disabled" | "not-chromium" | "missing-executable" | "none-found";

export type BrowserExecutableResolution =
  | { ok: true; executablePath: string; discovered: boolean }
  | { ok: false; code: BrowserUnavailableCode; reason: string };

/**
 * Executable names this may launch.
 *
 * An allowlist rather than a "does the file exist" check, because the setting's
 * own description states the risk: pointing it elsewhere would turn a browser
 * opt-in into arbitrary program execution. Chromium-family only — `chromium.launch`
 * speaks CDP and a Firefox or Safari binary would fail confusingly rather than
 * usefully.
 */
const ALLOWED_BASENAMES: readonly string[] = [
  "msedge.exe", "chrome.exe", "chromium.exe", "brave.exe", "thorium.exe",
  "google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable", "brave-browser",
  // macOS bundles: the binary inside `…app/Contents/MacOS/` has no extension.
  "Google Chrome", "Microsoft Edge", "Chromium", "Brave Browser",
];

function basenameOf(executablePath: string): string {
  const cut = executablePath.replace(/[\\/]+$/, "");
  const index = Math.max(cut.lastIndexOf("/"), cut.lastIndexOf("\\"));
  return index >= 0 ? cut.slice(index + 1) : cut;
}

/** Well-known install locations, most likely first. */
function discoveryCandidates(platform: NodeJS.Platform, env: NodeJS.ProcessEnv): string[] {
  if (platform === "win32") {
    const programFiles = env["ProgramFiles"] ?? "C:\\Program Files";
    const programFilesX86 = env["ProgramFiles(x86)"] ?? "C:\\Program Files (x86)";
    const localAppData = env["LOCALAPPDATA"] ?? "";
    return [
      // Edge first: it is present on every supported Windows install, so finding
      // it is the common case and probing for Chrome first would just be slower.
      `${programFilesX86}\\Microsoft\\Edge\\Application\\msedge.exe`,
      `${programFiles}\\Microsoft\\Edge\\Application\\msedge.exe`,
      `${programFiles}\\Google\\Chrome\\Application\\chrome.exe`,
      `${programFilesX86}\\Google\\Chrome\\Application\\chrome.exe`,
      ...(localAppData ? [`${localAppData}\\Google\\Chrome\\Application\\chrome.exe`] : []),
    ];
  }
  if (platform === "darwin") {
    return [
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
  }
  return [
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/usr/bin/microsoft-edge",
  ];
}

export interface BrowserExecutableOptions {
  /** `tools.browser.enabled`. The opt-in is checked here so one function answers "may this run, and with what". */
  enabled: boolean;
  /** `tools.browser.executablePath`; empty means discover. */
  configured?: string;
  platform?: NodeJS.Platform;
  env?: NodeJS.ProcessEnv;
  /** Injected so a test can state the rule without depending on what is installed. */
  exists?: (candidate: string) => boolean;
}

/**
 * Decide which browser binary to launch.
 *
 * Returns a refusal rather than throwing or silently falling back. A configured
 * path that cannot be used is reported as such: falling back to discovery would
 * launch a *different browser than the one the user named* and never say so.
 */
export function resolveBrowserExecutable(options: BrowserExecutableOptions): BrowserExecutableResolution {
  const platform = options.platform ?? process.platform;
  const env = options.env ?? process.env;
  const exists = options.exists ?? ((candidate: string) => {
    // Required lazily: this module is bundled into the sidecar, and the pure
    // resolution rules above must stay testable without a filesystem.
    const { existsSync } = require("node:fs") as typeof import("node:fs");
    return existsSync(candidate);
  });

  if (!options.enabled) {
    return { ok: false, code: "disabled", reason: "Browser tools are turned off. Enable `tools.browser.enabled` to use them." };
  }

  const configured = (options.configured ?? "").trim();
  if (configured.length > 0) {
    if (!ALLOWED_BASENAMES.includes(basenameOf(configured))) {
      // The name, not the path: this reason reaches the renderer and the model.
      return {
        ok: false,
        code: "not-chromium",
        reason: `'${basenameOf(configured)}' is not a Chromium-family browser this may launch. Expected one of: msedge.exe, chrome.exe, chromium.exe.`,
      };
    }
    if (!exists(configured)) {
      return { ok: false, code: "missing-executable", reason: "The configured browser executable does not exist." };
    }
    return { ok: true, executablePath: configured, discovered: false };
  }

  const found = discoveryCandidates(platform, env).find((candidate) => exists(candidate));
  if (!found) {
    return {
      ok: false,
      code: "none-found",
      reason: "No Chromium-family browser was found. Set `tools.browser.executablePath` to Edge, Chrome, or Chromium.",
    };
  }
  return { ok: true, executablePath: found, discovered: true };
}

// ---------------------------------------------------------------------------
// where it may navigate
// ---------------------------------------------------------------------------

export type BrowserUrlResolution = { ok: true; url: string } | { ok: false; reason: string };

/**
 * Hosts that are this machine or its network neighbourhood.
 *
 * Normalisation happens first, for the reason `ComfyUiEndpoint` records: WHATWG
 * `URL` folds `127.1`, `0x7f.1`, and full-width digits to one canonical form, so
 * the checks below see a single spelling instead of trying to enumerate them.
 */
function classifyHost(hostname: string): "loopback" | "private" | "public" {
  const host = hostname.toLowerCase().replace(/^\[|\]$/g, "");
  if (host === "localhost" || host === "::1" || host.endsWith(".localhost")) return "loopback";
  if (/^127\./.test(host)) return "loopback";

  // RFC1918, carrier-grade NAT, and link-local — including 169.254.169.254, the
  // cloud metadata address, which is the single most valuable SSRF target.
  if (/^10\./.test(host)) return "private";
  if (/^192\.168\./.test(host)) return "private";
  if (/^169\.254\./.test(host)) return "private";
  const octets = host.split(".");
  if (octets.length === 4 && octets[0] === "172") {
    const second = Number(octets[1]);
    if (Number.isInteger(second) && second >= 16 && second <= 31) return "private";
  }
  if (octets.length === 4 && octets[0] === "100") {
    const second = Number(octets[1]);
    if (Number.isInteger(second) && second >= 64 && second <= 127) return "private";
  }
  // IPv6 unique-local and link-local.
  if (/^f[cd][0-9a-f]{2}:/.test(host) || /^fe80:/.test(host)) return "private";
  // Names that only resolve on the local network.
  if (host.endsWith(".local") || host.endsWith(".internal") || host.endsWith(".home.arpa")) return "private";
  return "public";
}

/**
 * Validate a navigation target.
 *
 * `allowLoopback` widens loopback only. Private and link-local addresses stay
 * refused either way, and that asymmetry is deliberate: the setting is named for
 * developers pointing the browser at their own dev server, while 169.254.169.254
 * and the LAN are what an injected page would try to reach. Widening both under
 * one flag would hand out the second while the user was asking for the first.
 */
export function resolveBrowserUrl(raw: unknown, allowLoopback: boolean): BrowserUrlResolution {
  if (typeof raw !== "string" || raw.trim().length === 0) {
    return { ok: false, reason: "A 'url' argument is required." };
  }
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    return { ok: false, reason: "The URL is not valid. Expected something like https://example.com/page." };
  }

  if (url.protocol !== "http:" && url.protocol !== "https:") {
    // `file:` would read the disk through the browser, bypassing the filesystem
    // server's root check entirely; `data:` and `javascript:` are script injection
    // with extra steps.
    return { ok: false, reason: `The '${url.protocol}' scheme is refused. Only http:// and https:// may be opened.` };
  }
  if (url.username.length > 0 || url.password.length > 0) {
    return { ok: false, reason: "The URL must not contain credentials." };
  }

  const kind = classifyHost(url.hostname);
  if (kind === "private") {
    return { ok: false, reason: "Private and link-local addresses are refused, including cloud metadata endpoints." };
  }
  if (kind === "loopback" && !allowLoopback) {
    return { ok: false, reason: "Loopback addresses are refused. Enable `tools.browser.allowLoopback` to open a local development server." };
  }
  return { ok: true, url: url.toString() };
}
