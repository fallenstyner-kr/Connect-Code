"use strict";
var __create = Object.create;
var __defProp = Object.defineProperty;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __getProtoOf = Object.getPrototypeOf;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, { get: all[name], enumerable: true });
};
var __copyProps = (to, from, except, desc) => {
  if (from && typeof from === "object" || typeof from === "function") {
    for (let key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(to, key) && key !== except)
        __defProp(to, key, { get: () => from[key], enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable });
  }
  return to;
};
var __toESM = (mod, isNodeMode, target) => (target = mod != null ? __create(__getProtoOf(mod)) : {}, __copyProps(
  // If the importer is in node compatibility mode or this is not an ESM
  // file that has been converted to a CommonJS file using a Babel-
  // compatible transform (i.e. "__esModule" has not been set), then set
  // "default" to the CommonJS "module.exports" for node compatibility.
  isNodeMode || !mod || !mod.__esModule ? __defProp(target, "default", { value: mod, enumerable: true }) : target,
  mod
));
var __toCommonJS = (mod) => __copyProps(__defProp({}, "__esModule", { value: true }), mod);

// src/sidecars/filesystem/server.ts
var server_exports = {};
__export(server_exports, {
  handleFilesystemServerMessage: () => handleFilesystemServerMessage,
  resetFilesystemServerState: () => resetFilesystemServerState,
  setFilesystemServerEmit: () => setFilesystemServerEmit,
  startFilesystemServerStdio: () => startFilesystemServerStdio
});
module.exports = __toCommonJS(server_exports);
var import_promises = require("node:fs/promises");
var import_node_path = __toESM(require("node:path"));
var PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
var MAX_READ_BYTES = 1e6;
var MAX_ENTRIES = 1e3;
var roots = [];
var nextId = 1;
var pendingServerRequests = /* @__PURE__ */ new Map();
var emit = (message) => process.stdout.write(`${JSON.stringify(message)}
`);
function setFilesystemServerEmit(next) {
  emit = next;
}
function resetFilesystemServerState() {
  roots = [];
  nextId = 1;
  pendingServerRequests.clear();
}
function send(message) {
  emit(message);
}
function reply(id, result) {
  send({ jsonrpc: "2.0", id, result });
}
function toolError(id, message) {
  reply(id, { content: [{ type: "text", text: message }], isError: true });
}
function askClient(method, params) {
  const id = `srv-${nextId++}`;
  return new Promise((resolve) => {
    pendingServerRequests.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params });
    setTimeout(() => {
      if (pendingServerRequests.delete(id)) resolve(void 0);
    }, 5e3).unref?.();
  });
}
async function refreshRoots() {
  const answer = await askClient("roots/list", {});
  const list = answer?.roots;
  if (!Array.isArray(list)) return;
  const resolved = [];
  for (const entry of list) {
    const uri = entry?.uri;
    if (typeof uri !== "string" || !uri.startsWith("file://")) continue;
    try {
      const url = new URL(uri);
      const asPath = decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1");
      resolved.push(await (0, import_promises.realpath)(asPath));
    } catch {
    }
  }
  roots = resolved;
}
async function resolveInsideRoot(input) {
  if (typeof input !== "string" || input.length === 0) throw new Error("A 'path' argument is required.");
  if (roots.length === 0) throw new Error("No workspace root is available to this server.");
  let real;
  try {
    real = await (0, import_promises.realpath)(input);
  } catch {
    throw new Error("The path does not exist or is not readable.");
  }
  const inside = roots.some((root) => {
    const withSep = root.endsWith(import_node_path.default.sep) ? root : root + import_node_path.default.sep;
    return real === root || real.startsWith(withSep);
  });
  if (!inside) throw new Error("The path is outside the workspace root.");
  return real;
}
var TOOLS = [
  {
    name: "read_text_file",
    description: "Read a UTF-8 text file inside the workspace root.",
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] }
  },
  {
    name: "list_directory",
    description: "List entries of a directory inside the workspace root.",
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] }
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
    inputSchema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] }
  },
  {
    name: "list_allowed_directories",
    description: "Return the workspace roots this server may read.",
    inputSchema: { type: "object", properties: {} }
  }
];
async function callTool(id, name, args) {
  try {
    if (name === "list_allowed_directories") {
      return reply(id, { content: [{ type: "text", text: JSON.stringify(roots) }], isError: false });
    }
    if (name === "read_text_file") {
      const target = await resolveInsideRoot(args.path);
      const info = await (0, import_promises.stat)(target);
      if (!info.isFile()) return toolError(id, "The path is not a regular file.");
      if (info.size > MAX_READ_BYTES) {
        return toolError(id, `The file is larger than the ${MAX_READ_BYTES}-byte read limit.`);
      }
      const text = await (0, import_promises.readFile)(target, "utf8");
      return reply(id, { content: [{ type: "text", text }], isError: false });
    }
    if (name === "list_directory") {
      const target = await resolveInsideRoot(args.path);
      const entries = await (0, import_promises.readdir)(target, { withFileTypes: true });
      if (entries.length > MAX_ENTRIES) {
        return toolError(id, `The directory holds more than ${MAX_ENTRIES} entries.`);
      }
      const listed = entries.map((entry) => ({
        name: entry.name,
        kind: entry.isDirectory() ? "directory" : entry.isSymbolicLink() ? "symlink" : "file"
      }));
      return reply(id, { content: [{ type: "text", text: JSON.stringify(listed) }], isError: false });
    }
    if (name === "get_file_info") {
      const target = await resolveInsideRoot(args.path);
      const info = await (0, import_promises.stat)(target);
      const described = {
        kind: info.isDirectory() ? "directory" : info.isFile() ? "file" : "other",
        size: info.size,
        modifiedAt: new Date(info.mtimeMs).toISOString()
      };
      return reply(id, { content: [{ type: "text", text: JSON.stringify(described) }], isError: false });
    }
    return toolError(id, `Unknown tool: ${name}`);
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "The tool call failed.");
  }
}
async function handleFilesystemServerMessage(message) {
  if (message.method === void 0 && message.id !== void 0 && message.id !== null) {
    const resolve = pendingServerRequests.get(message.id);
    if (resolve) {
      pendingServerRequests.delete(message.id);
      resolve(message.result);
      return;
    }
  }
  const { id, method, params } = message;
  if (method === "initialize") {
    const requested = params?.protocolVersion;
    const agreed = typeof requested === "string" && PROTOCOL_VERSIONS.includes(requested) ? requested : PROTOCOL_VERSIONS[0];
    return reply(id, {
      protocolVersion: agreed,
      capabilities: { tools: {} },
      serverInfo: { name: "connect-local-filesystem", version: "1.0.0" }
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
    const name = params?.name;
    const args = params?.arguments ?? {};
    if (typeof name !== "string") return toolError(id, "A tool name is required.");
    if (roots.length === 0) await refreshRoots();
    return callTool(id, name, args);
  }
  if (method === "notifications/cancelled") return;
  if (id !== void 0 && id !== null) {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${String(method)}` } });
  }
}
function startFilesystemServerStdio() {
  const { createInterface } = require("node:readline");
  const reader = createInterface({ input: process.stdin });
  reader.on("line", (line) => {
    let parsed;
    try {
      parsed = JSON.parse(line);
    } catch {
      return;
    }
    const messages = Array.isArray(parsed) ? parsed : [parsed];
    for (const message of messages) {
      if (message && typeof message === "object") void handleFilesystemServerMessage(message);
    }
  });
}
if (require.main === module) startFilesystemServerStdio();
// Annotate the CommonJS export names for ESM import in node:
0 && (module.exports = {
  handleFilesystemServerMessage,
  resetFilesystemServerState,
  setFilesystemServerEmit,
  startFilesystemServerStdio
});
