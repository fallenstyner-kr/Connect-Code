/**
 * Where the ComfyUI backend lives, and why it can only ever be this machine
 * (GUI_Plan 45 §4.3-2).
 *
 * The Image/Video MCP servers are the first bundled servers that open a network
 * socket at all. Every other managed server either touches nothing
 * (`filesystem`) or is honestly labelled `internet-isolated`. An endpoint that
 * could name a remote host would mean a prompt, and the image generated from it,
 * leaving the machine — with no approval surface, because the tool call itself
 * looks identical either way.
 *
 * So the rule is structural rather than advisory: this function is the only way
 * an endpoint is produced, it returns a *normalised* string or a refusal, and
 * both the host and the sidecar run their input through it. A caller cannot
 * accidentally use the raw setting, because the raw setting is not a URL this
 * codebase ever passes to `fetch`.
 *
 * Normalisation before checking is deliberate. WHATWG `URL` folds `127.1`,
 * `0x7f.1`, and the full-width `①27.0.0.1` all to `127.0.0.1` (measured), so the
 * allowlist below sees one canonical form instead of trying to enumerate the
 * ways loopback can be spelled.
 */

/** ComfyUI's own default bind address. */
export const DEFAULT_COMFYUI_ENDPOINT = "http://127.0.0.1:8188";

/**
 * How the resolved endpoint reaches a sidecar running as a child process.
 *
 * A managed server's `args` cannot carry it: `validateServer` pins a managed
 * entry's `command`, `url`, and zone against the catalog but *not* its `args`,
 * so a workspace-scoped settings file could append its own — which is exactly
 * the remote endpoint this module exists to refuse.
 */
export const COMFYUI_ENDPOINT_ENV = "CONNECT_COMFYUI_ENDPOINT";

export type ComfyUiEndpointResolution =
  | { ok: true; endpoint: string }
  | { ok: false; reason: string };

/**
 * Hostnames that are this machine.
 *
 * `localhost` is included because it is what ComfyUI's own documentation prints
 * and refusing it would make the default configuration look broken. It is the
 * one entry that goes through OS name resolution, so a machine whose hosts file
 * has been rewritten could point it elsewhere — that requires administrator
 * rights, and an attacker holding those does not need this setting.
 */
function isLoopbackHost(hostname: string): boolean {
  const host = hostname.toLowerCase();
  if (host === "localhost") return true;
  // `URL.hostname` keeps the brackets for IPv6.
  if (host === "[::1]") return true;
  // The whole 127.0.0.0/8 block, not just 127.0.0.1: ComfyUI can be bound to
  // any of it, and every address in it is this machine.
  return /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host) && host.split(".").every((part) => Number(part) <= 255);
}

/**
 * Validate and canonicalise a configured ComfyUI endpoint.
 *
 * Returns a refusal rather than throwing or falling back to the default. A
 * silent fallback would mean a user who typed a remote address gets a working
 * local connection and never learns their setting was ignored; the caller shows
 * the reason instead.
 */
export function resolveComfyUiEndpoint(raw: string | undefined): ComfyUiEndpointResolution {
  const trimmed = (raw ?? "").trim();
  if (trimmed.length === 0) return { ok: true, endpoint: DEFAULT_COMFYUI_ENDPOINT };

  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return { ok: false, reason: "The ComfyUI endpoint is not a valid URL. Expected something like http://127.0.0.1:8188." };
  }

  if (url.protocol !== "http:") {
    // Not https: ComfyUI serves plain HTTP and a loopback socket has no
    // transport to protect. Accepting `https:` would mean deciding what to do
    // about a self-signed certificate, which is a larger question than this
    // setting should answer.
    return { ok: false, reason: "The ComfyUI endpoint must use http:// — ComfyUI serves plain HTTP on the loopback interface." };
  }

  if (url.username.length > 0 || url.password.length > 0) {
    // Refused rather than stripped: credentials in the URL would otherwise be
    // dropped without a word, and the user would be left debugging an auth
    // failure whose cause this code removed.
    return { ok: false, reason: "The ComfyUI endpoint must not contain credentials." };
  }

  if (!isLoopbackHost(url.hostname)) {
    return { ok: false, reason: "The ComfyUI endpoint must be on this machine (127.0.0.0/8, [::1], or localhost). A remote address is refused." };
  }

  if (url.pathname !== "/" || url.search.length > 0 || url.hash.length > 0) {
    return { ok: false, reason: "The ComfyUI endpoint must be an origin only, with no path, query, or fragment." };
  }

  // `url.port` is empty when it matches the scheme default (80). Spelling it
  // out keeps the result a single canonical form that string comparison and
  // logs can rely on.
  const port = url.port.length > 0 ? url.port : "80";
  return { ok: true, endpoint: `http://${url.hostname}:${port}` };
}
