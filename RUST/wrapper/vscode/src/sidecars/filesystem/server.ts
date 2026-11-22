/**
 * Read-only filesystem MCP server (GUI_Plan 42 L1).
 *
 * ## Why this is first-party rather than the upstream server
 *
 * GUI_Plan 42 §5 planned to bundle `modelcontextprotocol/servers/src/filesystem`
 * at a pinned tag. That server implements write, move, and delete tools, and
 * GUI_Plan 38 §2.3 requires the built-in Filesystem MCP to be read-only —
 * writes belong to the native file tool, which has the diff, checkpoint, and
 * approval boundary. Bundling it would have meant shipping write tools and then
 * disabling them, so the boundary would live in configuration and could be lost
 * to an edit. Here it is structural: no write tool exists to enable.
 *
 * The packaging path (`resources/mcp/**`, manifest, SHA-256, resolver) is
 * unchanged, so adding an upstream sidecar later is a manifest entry, not a
 * redesign.
 *
 * ## The boundary
 *
 * Every path argument is resolved with `realpath` and required to stay inside a
 * root. `realpath` rather than `resolve` because a symlink inside the workspace
 * pointing at `C:\Users\<name>\.ssh` resolves lexically to a path under the
 * root while reading a file that is not — the same class of escape GUI_Plan 38
 * §3 records against ImageSorcery's own path option.
 *
 * Roots come from the MCP `roots/list` request, not from a command-line flag,
 * so a workspace switch is picked up without restarting the process.
 */

import { realpath, readFile, readdir, stat } from "node:fs/promises";
import path from "node:path";

const PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/** Refuse rather than truncate: a silently shortened file reads as the whole file. */
const MAX_READ_BYTES = 1_000_000;
const MAX_ENTRIES = 1_000;

interface JsonRpcMessage {
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: unknown;
}

let roots: string[] = [];
let nextId = 1;
const pendingServerRequests = new Map<string | number, (value: unknown) => void>();

/**
 * Where outbound messages go.
 *
 * Injectable because this server has to run two ways, and the second one is not
 * optional. As a child process it writes JSON lines to stdout. Inside the host
 * process it hands objects to an in-process transport — which is the *only*
 * option in a packaged build, where the `RunAsNode` fuse correctly stops the
 * app binary from being usable as a Node interpreter, and there is no other
 * Node runtime on the machine to fall back to.
 */
type Emit = (message: Record<string, unknown>) => void;

let emit: Emit = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);

export function setFilesystemServerEmit(next: Emit): void {
  emit = next;
}

/** Clear per-connection state so one host can run sessions in sequence. */
export function resetFilesystemServerState(): void {
  roots = [];
  nextId = 1;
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

function askClient(method: string, params: Record<string, unknown>): Promise<unknown> {
  const id = `srv-${nextId++}`;
  return new Promise((resolve) => {
    pendingServerRequests.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params });
    // A client that never answers must not wedge the server; an empty root set
    // means every path is refused, which is the safe direction.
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
      const asPath = decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1");
      resolved.push(await realpath(asPath));
    } catch {
      // A root that cannot be resolved is skipped, not fatal: the remaining
      // roots are still usable and the tool call will say what was refused.
    }
  }
  roots = resolved;
}

/**
 * Resolve a request path, or throw with a reason that names no absolute path.
 *
 * The message deliberately does not echo the requested path back: this text can
 * reach a model's context, and a rejected `C:\Users\<name>\.ssh\id_rsa` would
 * disclose the account name and confirm the file exists.
 */
async function resolveInsideRoot(input: unknown): Promise<string> {
  if (typeof input !== "string" || input.length === 0) throw new Error("A 'path' argument is required.");
  if (roots.length === 0) throw new Error("No workspace root is available to this server.");
  let real: string;
  try {
    real = await realpath(input);
  } catch {
    throw new Error("The path does not exist or is not readable.");
  }
  const inside = roots.some((root) => {
    const withSep = root.endsWith(path.sep) ? root : root + path.sep;
    return real === root || real.startsWith(withSep);
  });
  if (!inside) throw new Error("The path is outside the workspace root.");
  return real;
}

const TOOLS = [
  {
    name: "read_text_file",
    description: "Read a UTF-8 text file inside the workspace root.",
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
  },
  {
    name: "list_directory",
    description: "List entries of a directory inside the workspace root.",
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
  },
  /*
   * The last two names match the upstream filesystem server's, and that is not
   * cosmetic.
   *
   * `McpCapabilityPolicy` holds the pinned tool inventory (GUI_Plan 38 MCP-G07)
   * and `classifyMcpCall` fails closed on anything not in it, so a tool named
   * `file_info` or `list_roots` is refused at the bridge — the path the agent
   * actually takes — while working fine through `McpLifecycle.call` directly.
   * That gap was real and only appeared when the packaged bridge path was run.
   *
   * Matching upstream also means swapping in the upstream sidecar later does not
   * rename tools out from under a model or a saved conversation.
   */
  {
    name: "get_file_info",
    description: "Return size, kind, and modification time for a path inside the workspace root.",
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
  },
  {
    name: "list_allowed_directories",
    description: "Return the workspace roots this server may read.",
    inputSchema: { type: "object", properties: {} },
  },
];

async function callTool(id: unknown, name: string, args: Record<string, unknown>): Promise<void> {
  try {
    if (name === "list_allowed_directories") {
      // Root paths are the user's own directory layout and are already known to
      // the client that supplied them, so returning them here discloses nothing new.
      return reply(id, { content: [{ type: "text", text: JSON.stringify(roots) }], isError: false });
    }

    if (name === "read_text_file") {
      const target = await resolveInsideRoot(args.path);
      const info = await stat(target);
      if (!info.isFile()) return toolError(id, "The path is not a regular file.");
      if (info.size > MAX_READ_BYTES) {
        return toolError(id, `The file is larger than the ${MAX_READ_BYTES}-byte read limit.`);
      }
      const text = await readFile(target, "utf8");
      return reply(id, { content: [{ type: "text", text }], isError: false });
    }

    if (name === "list_directory") {
      const target = await resolveInsideRoot(args.path);
      const entries = await readdir(target, { withFileTypes: true });
      if (entries.length > MAX_ENTRIES) {
        return toolError(id, `The directory holds more than ${MAX_ENTRIES} entries.`);
      }
      const listed = entries.map((entry) => ({
        name: entry.name,
        kind: entry.isDirectory() ? "directory" : entry.isSymbolicLink() ? "symlink" : "file",
      }));
      return reply(id, { content: [{ type: "text", text: JSON.stringify(listed) }], isError: false });
    }

    if (name === "get_file_info") {
      const target = await resolveInsideRoot(args.path);
      const info = await stat(target);
      const described = {
        kind: info.isDirectory() ? "directory" : info.isFile() ? "file" : "other",
        size: info.size,
        modifiedAt: new Date(info.mtimeMs).toISOString(),
      };
      return reply(id, { content: [{ type: "text", text: JSON.stringify(described) }], isError: false });
    }

    return toolError(id, `Unknown tool: ${name}`);
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "The tool call failed.");
  }
}

export async function handleFilesystemServerMessage(message: JsonRpcMessage): Promise<void> {
  // A reply to something this server asked the client.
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
    // Agree to the client's revision when it is one this server implements,
    // otherwise state the newest it can speak. Echoing an unknown revision back
    // would claim a compatibility the server has not got.
    const agreed = typeof requested === "string" && PROTOCOL_VERSIONS.includes(requested)
      ? requested
      : PROTOCOL_VERSIONS[0];
    return reply(id, {
      protocolVersion: agreed,
      capabilities: { tools: {} },
      serverInfo: { name: "connect-local-filesystem", version: "1.0.0" },
    });
  }

  if (method === "notifications/initialized") {
    await refreshRoots();
    return;
  }

  if (method === "notifications/roots/list_changed") {
    await refreshRoots();
    return;
  }

  if (method === "tools/list") return reply(id, { tools: TOOLS });

  if (method === "tools/call") {
    const name = (params as { name?: unknown })?.name;
    const args = ((params as { arguments?: unknown })?.arguments ?? {}) as Record<string, unknown>;
    if (typeof name !== "string") return toolError(id, "A tool name is required.");
    // Roots may not have arrived yet if the client never sent `initialized`.
    if (roots.length === 0) await refreshRoots();
    return callTool(id, name, args);
  }

  if (method === "notifications/cancelled") return;

  if (id !== undefined && id !== null) {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${String(method)}` } });
  }
}

/**
 * stdio entry point.
 *
 * Only started when this module is the process entry. Importing it in-process
 * must not attach a reader to the host's own stdin — that would steal the
 * host's input stream.
 */
export function startFilesystemServerStdio(): void {
  // Required lazily so an in-process host never loads readline at all.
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
      if (message && typeof message === "object") void handleFilesystemServerMessage(message as JsonRpcMessage);
    }
  });
}

// Only when this module is the process entry point. Importing it in-process
// must not attach a reader to the host's own stdin.
if ((require as unknown as { main?: unknown }).main === module) startFilesystemServerStdio();
