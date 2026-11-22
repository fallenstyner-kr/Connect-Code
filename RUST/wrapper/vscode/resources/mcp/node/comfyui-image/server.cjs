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

// src/sidecars/comfyui/server.ts
var server_exports = {};
__export(server_exports, {
  DEFAULT_COMFYUI_ENDPOINT: () => DEFAULT_COMFYUI_ENDPOINT,
  configureComfyUiServer: () => configureComfyUiServer,
  handleComfyUiServerMessage: () => handleComfyUiServerMessage,
  resetComfyUiServerState: () => resetComfyUiServerState,
  setComfyUiFetch: () => setComfyUiFetch,
  setComfyUiServerEmit: () => setComfyUiServerEmit,
  startComfyUiServerStdio: () => startComfyUiServerStdio
});
module.exports = __toCommonJS(server_exports);
var import_promises2 = require("node:fs/promises");
var import_node_crypto2 = require("node:crypto");
var import_node_path = __toESM(require("node:path"));

// src/engine/mcp/ComfyUiEndpoint.ts
var DEFAULT_COMFYUI_ENDPOINT = "http://127.0.0.1:8188";
var COMFYUI_ENDPOINT_ENV = "CONNECT_COMFYUI_ENDPOINT";
function isLoopbackHost(hostname) {
  const host = hostname.toLowerCase();
  if (host === "localhost") return true;
  if (host === "[::1]") return true;
  return /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host) && host.split(".").every((part) => Number(part) <= 255);
}
function resolveComfyUiEndpoint(raw) {
  const trimmed = (raw ?? "").trim();
  if (trimmed.length === 0) return { ok: true, endpoint: DEFAULT_COMFYUI_ENDPOINT };
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    return { ok: false, reason: "The ComfyUI endpoint is not a valid URL. Expected something like http://127.0.0.1:8188." };
  }
  if (url.protocol !== "http:") {
    return { ok: false, reason: "The ComfyUI endpoint must use http:// \u2014 ComfyUI serves plain HTTP on the loopback interface." };
  }
  if (url.username.length > 0 || url.password.length > 0) {
    return { ok: false, reason: "The ComfyUI endpoint must not contain credentials." };
  }
  if (!isLoopbackHost(url.hostname)) {
    return { ok: false, reason: "The ComfyUI endpoint must be on this machine (127.0.0.0/8, [::1], or localhost). A remote address is refused." };
  }
  if (url.pathname !== "/" || url.search.length > 0 || url.hash.length > 0) {
    return { ok: false, reason: "The ComfyUI endpoint must be an origin only, with no path, query, or fragment." };
  }
  const port = url.port.length > 0 ? url.port : "80";
  return { ok: true, endpoint: `http://${url.hostname}:${port}` };
}

// src/engine/runtime/WorkspaceDataPaths.ts
var import_node_crypto = require("node:crypto");
var import_promises = require("node:fs/promises");
var os = __toESM(require("node:os"));
var path = __toESM(require("node:path"));
var DATA_DIR_ENV = "CONNECT_CODE_DATA_DIR";
var WORKSPACE_DATA_DIR_ENV = "CONNECT_CODE_WORKSPACE_DATA_DIR";
var DATA_DIR_NAME = ".connect-code";
var WORKSPACES_DIR_NAME = "workspaces";
var WORKSPACE_MANIFEST_NAME = "workspace.json";
var LONG_DATA_ROOT_CHARS = 100;
var DATA_DIR_LOOKUP_TIMEOUT_MS = 2e3;
var SLUG_MAX_CHARS = 24;
var WINDOWS_RESERVED = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])$/i;
var WorkspaceDataPathError = class extends Error {
  constructor(code) {
    super(`workspace data path unavailable: ${code}`);
    this.code = code;
    this.name = "WorkspaceDataPathError";
  }
};
function classifyWin32Absolute(value) {
  if (/^[A-Za-z]:[\\/]/.test(value)) return { kind: "absolute", rest: 2 };
  if (/^\\\\\?\\[A-Za-z]:\\/.test(value)) return { kind: "absolute", rest: 6 };
  if (/^\\\\\?\\UNC\\[^\\/]+\\[^\\/]+/i.test(value)) return { kind: "absolute", rest: 0 };
  const unc = /^[\\/]{2}([^\\/]+)[\\/]([^\\/]+)/.exec(value);
  if (unc && unc[1] !== "?" && unc[1] !== ".") return { kind: "absolute", rest: 0 };
  if (/^[\\/]{2}/.test(value)) return { kind: "incomplete" };
  return { kind: "not-absolute" };
}
function parseAbsoluteDirValue(raw, platform = process.platform) {
  if (raw === void 0) return { kind: "unset" };
  if (raw.includes("\0")) return { kind: "rejected", code: "env-nul" };
  const value = raw.trim();
  if (value.length === 0) return { kind: "unset" };
  if (/["']/.test(value)) return { kind: "rejected", code: "env-quoted" };
  if (/%[^%]+%/.test(value)) return { kind: "rejected", code: "env-unexpanded-variable" };
  if (value.startsWith("~")) return { kind: "rejected", code: "env-tilde" };
  if (platform === "win32") {
    const shape = classifyWin32Absolute(value);
    if (shape.kind === "absolute") {
      if (value.indexOf(":", shape.rest) !== -1) return { kind: "rejected", code: "env-colon" };
      return { kind: "ok", path: path.win32.resolve(value) };
    }
    if (shape.kind === "incomplete") return { kind: "rejected", code: "env-incomplete-unc" };
    if (/^[A-Za-z]:/.test(value)) return { kind: "rejected", code: "env-drive-relative" };
    if (/^[\\/]/.test(value)) return { kind: "rejected", code: "env-root-relative" };
    return { kind: "rejected", code: "env-relative" };
  }
  if (value.startsWith("/")) return { kind: "ok", path: path.posix.resolve(value) };
  return { kind: "rejected", code: "env-relative" };
}
function isAbsoluteFor(platform, value) {
  if (platform === "win32") return classifyWin32Absolute(value).kind === "absolute";
  return value.startsWith("/");
}
function volatileRootName(platform, uid) {
  return platform !== "win32" && typeof uid === "number" ? `connect-code-volatile-${uid}` : "connect-code-volatile";
}
function defaultUid() {
  return typeof process.getuid === "function" ? process.getuid() : void 0;
}
function volatileDataRoot(deps) {
  const platform = deps.platform ?? process.platform;
  const base = (deps.tmpdir ?? os.tmpdir)();
  if (typeof base !== "string" || !isAbsoluteFor(platform, base)) throw new WorkspaceDataPathError("volatile-unavailable");
  return path.join(base, volatileRootName(platform, "uid" in deps ? deps.uid : defaultUid()));
}
function resolveUserDataRoot(env = process.env, deps = {}) {
  const platform = deps.platform ?? process.platform;
  const warnings = [];
  const finish = (root, source) => {
    if (root.length > LONG_DATA_ROOT_CHARS) warnings.push({ code: "long-path" });
    return { root, source, warnings };
  };
  const parsed = parseAbsoluteDirValue(env[DATA_DIR_ENV], platform);
  if (parsed.kind === "ok") {
    let volatileRoot;
    try {
      volatileRoot = volatileDataRoot(deps);
    } catch {
      volatileRoot = void 0;
    }
    return finish(parsed.path, volatileRoot !== void 0 && samePath(parsed.path, volatileRoot) ? "volatile" : "env");
  }
  if (parsed.kind === "rejected") warnings.push({ code: parsed.code, variable: DATA_DIR_ENV });
  let home;
  try {
    home = (deps.homedir ?? os.homedir)();
  } catch {
    warnings.push({ code: "home-unavailable" });
  }
  if (typeof home === "string" && home.length > 0) {
    if (isAbsoluteFor(platform, home)) return finish(path.join(home, DATA_DIR_NAME), "home");
    warnings.push({ code: "home-relative" });
  } else if (home !== void 0) {
    warnings.push({ code: "home-unavailable" });
  }
  try {
    return finish(volatileDataRoot(deps), "volatile");
  } catch {
    throw new WorkspaceDataPathError("data-root-unavailable");
  }
}
function normalizeWorkspaceRoot(root) {
  let normalized = path.resolve(root).replace(/[\\/]+$/, "");
  if (process.platform === "win32") normalized = normalized.toLowerCase();
  return normalized;
}
function workspaceKey(root) {
  return (0, import_node_crypto.createHash)("sha256").update(normalizeWorkspaceRoot(root)).digest("hex").slice(0, 16);
}
function workspaceSlug(root) {
  const base = path.basename(path.resolve(root).replace(/[\\/]+$/, "")).replace(/[. ]+$/, "");
  let chars = Array.from(base.replace(/[^\p{L}\p{N}._-]/gu, "_")).slice(0, SLUG_MAX_CHARS);
  let slug = chars.join("").replace(/\.+$/, "");
  if (slug.length === 0) return "ws";
  const dot = slug.indexOf(".");
  const stem = dot === -1 ? slug : slug.slice(0, dot);
  if (WINDOWS_RESERVED.test(stem)) {
    chars = Array.from(`${stem}_${slug.slice(stem.length)}`).slice(0, SLUG_MAX_CHARS);
    slug = chars.join("").replace(/\.+$/, "");
  }
  return slug;
}
function workspaceDirName(slug, key, suffix) {
  return suffix !== void 0 && suffix >= 2 ? `${slug}-${key}-${suffix}` : `${slug}-${key}`;
}
function relativeIsInside(rel) {
  if (rel === "") return true;
  if (path.isAbsolute(rel)) return false;
  return rel !== ".." && !rel.startsWith(`..${path.sep}`) && !rel.startsWith("../");
}
function isSameOrInside(child, parent) {
  return relativeIsInside(path.relative(parent, child));
}
function samePath(a, b) {
  return path.relative(a, b) === "";
}
var dirNameCache = /* @__PURE__ */ new Map();
function cacheKey(dataRoot, key) {
  const root = process.platform === "win32" ? dataRoot.toLowerCase() : dataRoot;
  return `${root}\0${key}`;
}
function resolveWorkspaceData(root, env = process.env, deps = {}) {
  const platform = deps.platform ?? process.platform;
  const dataRootResolution = resolveUserDataRoot(env, deps);
  const dataRoot = dataRootResolution.root;
  const warnings = [...dataRootResolution.warnings];
  const resolvedRoot = path.resolve(root);
  const normalizedRoot = normalizeWorkspaceRoot(root);
  const key = workspaceKey(root);
  const slug = workspaceSlug(root);
  const base = { normalizedRoot, key, slug, dataRoot, dataRootSource: dataRootResolution.source };
  if (isSameOrInside(dataRoot, resolvedRoot)) warnings.push({ code: "data-root-inside-workspace" });
  const override = parseAbsoluteDirValue(env[WORKSPACE_DATA_DIR_ENV], platform);
  if (override.kind === "ok") {
    return { ...base, kind: "override", dir: override.path, legacy: { migrate: false, reason: "override" }, warnings };
  }
  if (override.kind === "rejected") warnings.push({ code: override.code, variable: WORKSPACE_DATA_DIR_ENV });
  const workspacesDir = path.join(dataRoot, WORKSPACES_DIR_NAME);
  const rel = path.relative(workspacesDir, resolvedRoot);
  if (rel !== "" && relativeIsInside(rel)) {
    const segments = rel.split(/[\\/]+/);
    const isWorktrees = platform === "win32" ? segments[1]?.toLowerCase() === "worktrees" : segments[1] === "worktrees";
    if (segments.length >= 3 && segments[0] && isWorktrees && segments[2]) {
      const worktree = path.join(workspacesDir, segments[0], segments[1], segments[2]);
      return { ...base, kind: "worktree-in-place", dir: path.join(worktree, DATA_DIR_NAME), legacy: { migrate: false, reason: "worktree" }, warnings };
    }
  }
  const name = dirNameCache.get(cacheKey(dataRoot, key)) ?? workspaceDirName(slug, key);
  const legacy = samePath(legacyWorkspaceStateDir(root), dataRoot) ? { migrate: false, reason: "home-workspace" } : { migrate: true };
  return { ...base, kind: "central", dir: path.join(workspacesDir, name), legacy, warnings };
}
function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
function chooseWorkspaceDirName(slug, key, normalizedRoot, candidates, occupied = candidates.map((candidate) => candidate.name)) {
  const pattern = new RegExp(`-${escapeRegExp(key)}(?:-([1-9]\\d*))?$`, "i");
  const sameRoot = (value) => typeof value === "string" && normalizeWorkspaceRoot(value) === normalizeWorkspaceRoot(normalizedRoot);
  const defaultName = workspaceDirName(slug, key);
  const rank = (name) => {
    const suffix = Number(pattern.exec(name)?.[1] ?? 1);
    return [name.toLowerCase() === defaultName.toLowerCase() ? 0 : 1, suffix, name];
  };
  const best = (names) => names.sort((a, b) => {
    const [ra, rb] = [rank(a), rank(b)];
    return ra[0] - rb[0] || ra[1] - rb[1] || (ra[2] < rb[2] ? -1 : ra[2] > rb[2] ? 1 : 0);
  })[0];
  const verified = [];
  const unverified = [];
  const rejected = [];
  for (const candidate of candidates) {
    const match = pattern.exec(candidate.name);
    if (!match || match[1] !== void 0 && Number(match[1]) < 2) continue;
    const manifest = candidate.manifest;
    if (typeof manifest === "object" && manifest !== null && typeof manifest.normalizedRoot === "string") {
      (sameRoot(manifest.normalizedRoot) ? verified : rejected).push(candidate.name);
    } else {
      unverified.push(candidate.name);
    }
  }
  if (verified.length > 0) return { name: best(verified), reason: "existing-verified", rejected };
  if (unverified.length > 0) return { name: best(unverified), reason: "existing-unverified", rejected };
  const taken = new Set(occupied.map((name) => name.toLowerCase()));
  if (rejected.length === 0 && !taken.has(defaultName.toLowerCase())) return { name: defaultName, reason: "new", rejected };
  for (let suffix = 2; ; suffix += 1) {
    const name = workspaceDirName(slug, key, suffix);
    if (!taken.has(name.toLowerCase())) return { name, reason: "collision", rejected };
  }
}
async function withTimeout(work, ms) {
  let timer;
  const timeout = new Promise((resolve2) => {
    timer = setTimeout(() => resolve2("timeout"), ms);
    timer.unref?.();
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}
async function readManifest(file) {
  try {
    const parsed = JSON.parse((await (0, import_promises.readFile)(file, "utf8")).replace(/^\uFEFF/, ""));
    return typeof parsed === "object" && parsed !== null ? parsed : "unreadable";
  } catch (error) {
    return error?.code === "ENOENT" ? "missing" : "unreadable";
  }
}
var scansInFlight = /* @__PURE__ */ new Map();
var cacheGeneration = 0;
function scanWorkspaceDirs(memo, workspacesDir, resolution) {
  const running = scansInFlight.get(memo);
  if (running) return running;
  const generation = cacheGeneration;
  const scan = (async () => {
    const entries = await (0, import_promises.readdir)(workspacesDir, { withFileTypes: true }).catch(() => []);
    const keyPattern = new RegExp(`-${escapeRegExp(resolution.key)}(?:-[1-9]\\d*)?$`, "i");
    const candidates = [];
    let incomplete = false;
    for (const entry of entries.filter((item) => item.isDirectory() && keyPattern.test(item.name))) {
      const manifest = await readManifest(path.join(workspacesDir, entry.name, WORKSPACE_MANIFEST_NAME));
      if (manifest === "unreadable") incomplete = true;
      candidates.push({ name: entry.name, manifest });
    }
    const occupied = entries.map((entry) => entry.name);
    const choice = chooseWorkspaceDirName(resolution.slug, resolution.key, resolution.normalizedRoot, candidates, occupied);
    if (!incomplete && generation === cacheGeneration) dirNameCache.set(memo, choice.name);
    return { choice, incomplete };
  })();
  const tracked = scan.finally(() => {
    if (scansInFlight.get(memo) === tracked) scansInFlight.delete(memo);
  });
  scansInFlight.set(memo, tracked);
  return tracked;
}
async function findWorkspaceDataDir(root, env = process.env, deps = {}) {
  const resolution = resolveWorkspaceData(root, env, deps);
  if (resolution.kind !== "central") return { ...resolution, provisional: false };
  const memo = cacheKey(resolution.dataRoot, resolution.key);
  if (dirNameCache.has(memo)) return { ...resolution, provisional: false };
  const workspacesDir = path.join(resolution.dataRoot, WORKSPACES_DIR_NAME);
  const scanned = await withTimeout(scanWorkspaceDirs(memo, workspacesDir, resolution), DATA_DIR_LOOKUP_TIMEOUT_MS);
  if (scanned === "timeout") return { ...resolution, provisional: true };
  const { choice, incomplete } = scanned;
  return { ...resolution, dir: path.join(workspacesDir, choice.name), choice, provisional: incomplete };
}
function statePathsForDataDir(dir) {
  const at = (...segments) => path.join(dir, ...segments);
  return {
    dir,
    goals: at("goals.json"),
    plans: at("plans.json"),
    multiEdit: at("multi-edit.json"),
    agents: at("agents.json"),
    workerTasks: at("worker-tasks.json"),
    journal: at("execution-journal.json"),
    undo: at("undo"),
    omc: at("omc"),
    logs: at("logs"),
    attachments: at("attachments"),
    browser: at("browser"),
    comfy: at("comfy"),
    worktrees: at("worktrees"),
    contextStore: at("context-store"),
    memoryLog: at("memory.md"),
    tokenCalibration: at("token-calibration.json"),
    serverCapabilities: at("server-capabilities.json"),
    contextWindows: at("context-windows.json"),
    backups: at("backups"),
    vs2022: at("vs2022"),
    skillsGenerated: at("skills-generated"),
    manifest: at(WORKSPACE_MANIFEST_NAME)
  };
}
function legacyWorkspaceStateDir(root) {
  return path.join(path.resolve(root), DATA_DIR_NAME);
}

// src/engine/tools/impls/workspacePathGuard.ts
var VIRTUAL_DATA_PREFIX = "connect-data:";
var MANAGED_READ_ROOTS = ["attachments", "browser", "comfy"];
var MANAGED_READ_ROOT_SET = new Set(MANAGED_READ_ROOTS);
function virtualDataPath(root, ...segments) {
  return `${VIRTUAL_DATA_PREFIX}${[root, ...segments].join("/")}`;
}

// src/sidecars/comfyui/graph.ts
var ComfyGraphError = class extends Error {
  constructor(code, detail) {
    super(`${code}: ${detail}`);
    this.code = code;
    this.name = "ComfyGraphError";
  }
};
var IMAGE_LIMITS = {
  minDimension: 64,
  maxDimension: 2048,
  /** Latent space is 8×-downsampled; a non-multiple would be silently rounded by ComfyUI. */
  dimensionStep: 8,
  maxSteps: 150,
  maxCfg: 30,
  maxBatch: 4,
  maxPromptChars: 8e3,
  /** 2^53-1: beyond this a JS number stops being an exact integer, so the seed would not round-trip. */
  maxSeed: 9007199254740991
};
var VIDEO_LIMITS = {
  minDimension: 64,
  maxDimension: 1280,
  dimensionStep: 8,
  minFrames: 1,
  maxFrames: 240,
  minFps: 1,
  maxFps: 60
};
var SAMPLERS = [
  "euler",
  "euler_ancestral",
  "heun",
  "dpm_2",
  "dpm_2_ancestral",
  "lms",
  "dpm_fast",
  "dpm_adaptive",
  "dpmpp_2s_ancestral",
  "dpmpp_sde",
  "dpmpp_2m",
  "dpmpp_2m_sde",
  "dpmpp_3m_sde",
  "ddim",
  "uni_pc"
];
var SCHEDULERS = ["normal", "karras", "exponential", "sgm_uniform", "simple", "ddim_uniform", "beta"];
function requireInt(value, field, min, max, fallback) {
  if (value === void 0 || value === null) return fallback;
  if (typeof value !== "number" || !Number.isInteger(value)) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a whole number.`);
  }
  if (value < min || value > max) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be between ${min} and ${max}.`);
  }
  return value;
}
function normaliseImageRequest(args, defaultCheckpoint) {
  const prompt = typeof args.prompt === "string" ? args.prompt.trim() : "";
  if (prompt.length === 0) throw new ComfyGraphError("COMFY_BAD_ARGUMENT", "A non-empty 'prompt' is required.");
  if (prompt.length > IMAGE_LIMITS.maxPromptChars) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'prompt' is longer than ${IMAGE_LIMITS.maxPromptChars} characters.`);
  }
  const negativePrompt = typeof args.negativePrompt === "string" ? args.negativePrompt.slice(0, IMAGE_LIMITS.maxPromptChars) : "";
  const checkpoint = typeof args.checkpoint === "string" && args.checkpoint.trim().length > 0 ? args.checkpoint.trim() : defaultCheckpoint;
  if (checkpoint.length === 0) {
    throw new ComfyGraphError("COMFY_NO_CHECKPOINT", "ComfyUI reported no checkpoints. Put a model file in ComfyUI's models/checkpoints directory.");
  }
  const width = requireInt(args.width, "width", IMAGE_LIMITS.minDimension, IMAGE_LIMITS.maxDimension, 1024);
  const height = requireInt(args.height, "height", IMAGE_LIMITS.minDimension, IMAGE_LIMITS.maxDimension, 1024);
  for (const [field, value] of [["width", width], ["height", height]]) {
    if (value % IMAGE_LIMITS.dimensionStep !== 0) {
      throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a multiple of ${IMAGE_LIMITS.dimensionStep}.`);
    }
  }
  const steps = requireInt(args.steps, "steps", 1, IMAGE_LIMITS.maxSteps, 20);
  const batch = requireInt(args.batch, "batch", 1, IMAGE_LIMITS.maxBatch, 1);
  const seed = requireInt(args.seed, "seed", 0, IMAGE_LIMITS.maxSeed, 0);
  let cfg = 7;
  if (args.cfg !== void 0 && args.cfg !== null) {
    if (typeof args.cfg !== "number" || !Number.isFinite(args.cfg) || args.cfg < 0 || args.cfg > IMAGE_LIMITS.maxCfg) {
      throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'cfg' must be a number between 0 and ${IMAGE_LIMITS.maxCfg}.`);
    }
    cfg = args.cfg;
  }
  const sampler = typeof args.sampler === "string" && args.sampler.length > 0 ? args.sampler : "euler";
  if (!SAMPLERS.includes(sampler)) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `Unknown 'sampler'. Accepted: ${SAMPLERS.join(", ")}.`);
  }
  const scheduler = typeof args.scheduler === "string" && args.scheduler.length > 0 ? args.scheduler : "normal";
  if (!SCHEDULERS.includes(scheduler)) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `Unknown 'scheduler'. Accepted: ${SCHEDULERS.join(", ")}.`);
  }
  return { prompt, negativePrompt, checkpoint, width, height, steps, cfg, seed, batch, sampler, scheduler };
}
function normaliseVideoRequest(args) {
  const base = normaliseImageRequest({ ...args, batch: 1, width: void 0, height: void 0 }, "-");
  const width = requireInt(args.width, "width", VIDEO_LIMITS.minDimension, VIDEO_LIMITS.maxDimension, 832);
  const height = requireInt(args.height, "height", VIDEO_LIMITS.minDimension, VIDEO_LIMITS.maxDimension, 480);
  for (const [field, value] of [["width", width], ["height", height]]) {
    if (value % VIDEO_LIMITS.dimensionStep !== 0) {
      throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a multiple of ${VIDEO_LIMITS.dimensionStep}.`);
    }
  }
  const frames = requireInt(args.frames, "frames", VIDEO_LIMITS.minFrames, VIDEO_LIMITS.maxFrames, 49);
  const fps = requireInt(args.fps, "fps", VIDEO_LIMITS.minFps, VIDEO_LIMITS.maxFps, 16);
  return { ...base, width, height, frames, fps };
}
function buildTextToImageGraph(request, filenamePrefix) {
  return {
    "1": { class_type: "CheckpointLoaderSimple", inputs: { ckpt_name: request.checkpoint } },
    "2": { class_type: "CLIPTextEncode", inputs: { text: request.prompt, clip: ["1", 1] } },
    "3": { class_type: "CLIPTextEncode", inputs: { text: request.negativePrompt, clip: ["1", 1] } },
    "4": { class_type: "EmptyLatentImage", inputs: { width: request.width, height: request.height, batch_size: request.batch } },
    "5": {
      class_type: "KSampler",
      inputs: {
        seed: request.seed,
        steps: request.steps,
        cfg: request.cfg,
        sampler_name: request.sampler,
        scheduler: request.scheduler,
        denoise: 1,
        model: ["1", 0],
        positive: ["2", 0],
        negative: ["3", 0],
        latent_image: ["4", 0]
      }
    },
    "6": { class_type: "VAEDecode", inputs: { samples: ["5", 0], vae: ["1", 2] } },
    "7": { class_type: "SaveImage", inputs: { filename_prefix: filenamePrefix, images: ["6", 0] } }
  };
}
var MAX_WORKFLOW_NODES = 500;
function parseWorkflowGraph(text) {
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow file is not valid JSON.");
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow file must be a JSON object.");
  }
  const record = parsed;
  if (Array.isArray(record.nodes) || Array.isArray(record.links)) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "This looks like a ComfyUI editor workflow. Re-export it with 'Save (API format)'.");
  }
  const entries = Object.entries(record);
  if (entries.length === 0) throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow has no nodes.");
  if (entries.length > MAX_WORKFLOW_NODES) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `The workflow has more than ${MAX_WORKFLOW_NODES} nodes.`);
  }
  const graph = {};
  for (const [id, value] of entries) {
    const node = value;
    if (!value || typeof value !== "object" || typeof node.class_type !== "string") {
      throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `Node '${id}' has no class_type. Re-export the workflow with 'Save (API format)'.`);
    }
    graph[id] = {
      class_type: node.class_type,
      inputs: node.inputs && typeof node.inputs === "object" && !Array.isArray(node.inputs) ? { ...node.inputs } : {}
    };
  }
  return graph;
}
function applyWorkflowPlaceholders(graph, request) {
  const numeric = {
    "%seed%": request.seed,
    "%width%": request.width,
    "%height%": request.height,
    "%steps%": request.steps,
    "%cfg%": request.cfg,
    "%batch%": request.batch
  };
  if ("frames" in request) {
    numeric["%frames%"] = request.frames;
    numeric["%fps%"] = request.fps;
  }
  const textual = {
    "%prompt%": request.prompt,
    "%negative_prompt%": request.negativePrompt,
    "%checkpoint%": request.checkpoint
  };
  const replaced = /* @__PURE__ */ new Set();
  const out = {};
  for (const [id, node] of Object.entries(graph)) {
    const inputs = {};
    for (const [key, value] of Object.entries(node.inputs)) {
      if (typeof value !== "string") {
        inputs[key] = value;
        continue;
      }
      const exact = value.trim();
      if (exact in numeric) {
        inputs[key] = numeric[exact];
        replaced.add(exact);
        continue;
      }
      let next = value;
      for (const [token, replacement] of Object.entries(textual)) {
        if (next.includes(token)) {
          next = next.split(token).join(replacement);
          replaced.add(token);
        }
      }
      for (const [token, replacement] of Object.entries(numeric)) {
        if (next.includes(token)) {
          next = next.split(token).join(String(replacement));
          replaced.add(token);
        }
      }
      inputs[key] = next;
    }
    out[id] = { class_type: node.class_type, inputs };
  }
  return { graph: out, replaced: [...replaced].sort() };
}

// src/sidecars/comfyui/server.ts
var PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
var WORKFLOW_DIR = [".connect-code", "comfy-workflows"];
var HTTP_TIMEOUT_MS = 15e3;
var DOWNLOAD_TIMEOUT_MS = 6e4;
var POLL_INTERVAL_MS = 1e3;
var DEFAULT_RUN_TIMEOUT_MS = 10 * 6e4;
var MAX_RUN_TIMEOUT_MS = 30 * 6e4;
var MAX_MISSING_POLLS = 5;
var MAX_CONCURRENT_RUNS = 2;
var MAX_IMAGES_PER_RUN = 16;
var MAX_IMAGE_BYTES = 32 * 1024 * 1024;
var MAX_RUN_BYTES = 128 * 1024 * 1024;
var MAX_VIDEOS_PER_RUN = 4;
var MAX_VIDEO_BYTES = 512 * 1024 * 1024;
var MAX_VIDEO_RUN_BYTES = 1024 * 1024 * 1024;
var DEFAULT_VIDEO_TIMEOUT_MS = 20 * 6e4;
var MAX_WORKFLOW_BYTES = 1024 * 1024;
var MAX_LISTED_WORKFLOWS = 200;
var emit = (message) => process.stdout.write(`${JSON.stringify(message)}
`);
var httpFetch = (url, init) => fetch(url, init);
var roots = [];
var nextId = 1;
var endpointOverride;
var pendingServerRequests = /* @__PURE__ */ new Map();
var activeRuns = /* @__PURE__ */ new Map();
var clientId = (0, import_node_crypto2.randomUUID)();
function setComfyUiServerEmit(next) {
  emit = next;
}
function setComfyUiFetch(next) {
  httpFetch = next ?? ((url, init) => fetch(url, init));
}
function configureComfyUiServer(options) {
  endpointOverride = options.endpoint;
  dataDirOverride = options.dataDir;
}
var dataDirOverride;
async function comfyOutputRoot(root) {
  if (dataDirOverride && import_node_path.default.isAbsolute(dataDirOverride)) return statePathsForDataDir(dataDirOverride).comfy;
  return statePathsForDataDir((await findWorkspaceDataDir(root)).dir).comfy;
}
function resetComfyUiServerState() {
  roots = [];
  nextId = 1;
  pendingServerRequests.clear();
  activeRuns.clear();
}
function send(message) {
  emit(message);
}
function reply(id, result) {
  send({ jsonrpc: "2.0", id, result });
}
function toolText(id, text) {
  reply(id, { content: [{ type: "text", text }], isError: false });
}
function toolError(id, message) {
  reply(id, { content: [{ type: "text", text: message }], isError: true });
}
function currentEndpoint() {
  return resolveComfyUiEndpoint(endpointOverride ?? process.env[COMFYUI_ENDPOINT_ENV]);
}
function askClient(method, params) {
  const id = `srv-${nextId++}`;
  return new Promise((resolve2) => {
    pendingServerRequests.set(id, resolve2);
    send({ jsonrpc: "2.0", id, method, params });
    setTimeout(() => {
      if (pendingServerRequests.delete(id)) resolve2(void 0);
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
      resolved.push(decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1"));
    } catch {
    }
  }
  roots = resolved;
}
var ComfyHttpError = class extends Error {
  constructor(code, detail) {
    super(`${code}: ${detail}`);
    this.code = code;
    this.name = "ComfyHttpError";
  }
};
async function comfyRequest(endpoint, route, init = {}) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), init.timeoutMs ?? HTTP_TIMEOUT_MS);
  try {
    return await httpFetch(`${endpoint}${route}`, {
      method: init.method ?? "GET",
      headers: init.body === void 0 ? {} : { "content-type": "application/json" },
      body: init.body === void 0 ? void 0 : JSON.stringify(init.body),
      signal: controller.signal
    });
  } catch (error) {
    throw new ComfyHttpError(
      "COMFY_UNREACHABLE",
      `ComfyUI did not answer at ${endpoint}. Start ComfyUI (its console prints this address) and try again. [${error instanceof Error ? error.name : "error"}]`
    );
  } finally {
    clearTimeout(timer);
  }
}
async function comfyJson(endpoint, route, init = {}) {
  const response = await comfyRequest(endpoint, route, init);
  const text = await response.text().catch(() => "");
  if (!response.ok) {
    throw new ComfyHttpError("COMFY_REQUEST_FAILED", `ComfyUI answered ${response.status} for ${route}: ${text.slice(0, 500)}`);
  }
  if (text.trim().length === 0) return {};
  try {
    return JSON.parse(text);
  } catch {
    throw new ComfyHttpError("COMFY_BAD_RESPONSE", `ComfyUI returned a non-JSON body for ${route}.`);
  }
}
function workspaceRoot() {
  if (roots.length === 0) {
    throw new ComfyHttpError("COMFY_NO_WORKSPACE", "No workspace root is available to this server, so there is nowhere to save images.");
  }
  return roots[0];
}
function safeFileName(raw, fallback) {
  const base = import_node_path.default.basename(raw).replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^\.+/, "").slice(0, 80);
  return base.length > 0 ? base : fallback;
}
var TOOLS = [
  {
    name: "comfy_status",
    description: "Report whether the local ComfyUI backend is reachable, and list the checkpoints it can load.",
    inputSchema: { type: "object", properties: {} }
  },
  {
    name: "comfy_list_workflows",
    description: "List API-format ComfyUI workflow files saved under .connect-code/comfy-workflows in the workspace.",
    inputSchema: { type: "object", properties: {} }
  },
  {
    name: "comfy_generate_image",
    description: "Generate images with the local ComfyUI backend and save them in the app's data folder (not the workspace); the result lists read-only connect-data:comfy/\u2026 paths that read_media_file can open. Uses a built-in Stable Diffusion text-to-image graph, or a named workflow file for other model families (FLUX, video).",
    inputSchema: {
      type: "object",
      properties: {
        prompt: { type: "string", description: "What to generate." },
        negativePrompt: { type: "string", description: "What to avoid." },
        checkpoint: { type: "string", description: "Checkpoint file name as reported by comfy_status. Defaults to the first one." },
        workflow: { type: "string", description: "Name of a file from comfy_list_workflows. When set, the built-in graph is not used." },
        width: { type: "number" },
        height: { type: "number" },
        steps: { type: "number" },
        cfg: { type: "number" },
        seed: { type: "number" },
        batch: { type: "number" },
        sampler: { type: "string", enum: [...SAMPLERS] },
        scheduler: { type: "string", enum: [...SCHEDULERS] },
        timeoutMs: { type: "number", description: `Overall deadline for the run. Default ${DEFAULT_RUN_TIMEOUT_MS}, maximum ${MAX_RUN_TIMEOUT_MS}.` }
      },
      required: ["prompt"]
    }
  },
  {
    name: "comfy_generate_video",
    description: "Generate a video with the local ComfyUI backend and save it in the app's data folder (not the workspace) under a read-only connect-data:comfy/\u2026 path. Requires a named API-format workflow from comfy_list_workflows \u2014 each video model (Wan, Hunyuan, AnimateDiff, SVD) needs its own node layout, so there is no built-in graph.",
    inputSchema: {
      type: "object",
      properties: {
        prompt: { type: "string", description: "What to generate." },
        negativePrompt: { type: "string", description: "What to avoid." },
        workflow: { type: "string", description: "Name of a file from comfy_list_workflows. Required." },
        width: { type: "number", description: `${VIDEO_LIMITS.minDimension}-${VIDEO_LIMITS.maxDimension}, multiple of ${VIDEO_LIMITS.dimensionStep}.` },
        height: { type: "number", description: `${VIDEO_LIMITS.minDimension}-${VIDEO_LIMITS.maxDimension}, multiple of ${VIDEO_LIMITS.dimensionStep}.` },
        frames: { type: "number", description: `How many frames to render. ${VIDEO_LIMITS.minFrames}-${VIDEO_LIMITS.maxFrames}.` },
        fps: { type: "number", description: `Playback rate written into the file. ${VIDEO_LIMITS.minFps}-${VIDEO_LIMITS.maxFps}.` },
        steps: { type: "number" },
        cfg: { type: "number" },
        seed: { type: "number" },
        sampler: { type: "string", enum: [...SAMPLERS] },
        scheduler: { type: "string", enum: [...SCHEDULERS] },
        timeoutMs: { type: "number", description: `Overall deadline. Default ${DEFAULT_VIDEO_TIMEOUT_MS}, maximum ${MAX_RUN_TIMEOUT_MS}.` }
      },
      required: ["prompt", "workflow"]
    }
  }
];
async function listCheckpoints(endpoint) {
  const info = await comfyJson(endpoint, "/object_info/CheckpointLoaderSimple");
  const candidate = info.CheckpointLoaderSimple?.input?.required?.ckpt_name?.[0];
  if (!Array.isArray(candidate)) return [];
  return candidate.filter((entry) => typeof entry === "string");
}
async function toolStatus(id) {
  const resolved = currentEndpoint();
  if (!resolved.ok) return toolError(id, resolved.reason);
  const { endpoint } = resolved;
  let stats;
  try {
    stats = await comfyJson(endpoint, "/system_stats");
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "ComfyUI could not be reached.");
  }
  const devices = (stats.devices ?? []).slice(0, 8).map((device) => ({
    name: typeof device.name === "string" ? device.name : "unknown",
    type: typeof device.type === "string" ? device.type : "unknown",
    vramTotal: typeof device.vram_total === "number" ? device.vram_total : void 0,
    vramFree: typeof device.vram_free === "number" ? device.vram_free : void 0
  }));
  let checkpoints = [];
  let checkpointError;
  try {
    checkpoints = await listCheckpoints(endpoint);
  } catch (error) {
    checkpointError = error instanceof Error ? error.message : "The checkpoint list could not be read.";
  }
  return toolText(id, JSON.stringify({
    reachable: true,
    endpoint,
    comfyuiVersion: typeof stats.system?.comfyui_version === "string" ? stats.system.comfyui_version : void 0,
    devices,
    checkpoints: checkpoints.slice(0, 100),
    checkpointCount: checkpoints.length,
    checkpointError,
    note: checkpoints.length === 0 && !checkpointError ? "ComfyUI is running but reports no checkpoints. Put a model file in its models/checkpoints directory, or use a workflow file." : void 0
  }, null, 2));
}
async function toolListWorkflows(id) {
  let dir;
  try {
    dir = import_node_path.default.join(workspaceRoot(), ...WORKFLOW_DIR);
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "No workspace root is available.");
  }
  let names;
  try {
    names = await (0, import_promises2.readdir)(dir);
  } catch {
    return toolText(id, JSON.stringify({
      directory: WORKFLOW_DIR.join("/"),
      workflows: [],
      note: `No workflow directory yet. Create ${WORKFLOW_DIR.join("/")} in the workspace and save ComfyUI exports there with 'Save (API format)'.`
    }, null, 2));
  }
  const workflows = names.filter((name) => name.toLowerCase().endsWith(".json")).sort().slice(0, MAX_LISTED_WORKFLOWS);
  return toolText(id, JSON.stringify({ directory: WORKFLOW_DIR.join("/"), workflows, count: workflows.length }, null, 2));
}
async function loadWorkflow(name) {
  const safe = safeFileName(name, "");
  if (safe.length === 0 || !safe.toLowerCase().endsWith(".json")) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "'workflow' must be the name of a .json file listed by comfy_list_workflows.");
  }
  const file = import_node_path.default.join(workspaceRoot(), ...WORKFLOW_DIR, safe);
  let text;
  try {
    text = await (0, import_promises2.readFile)(file, "utf8");
  } catch {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `No workflow named '${safe}' in ${WORKFLOW_DIR.join("/")}. Use comfy_list_workflows to see what is there.`);
  }
  if (text.length > MAX_WORKFLOW_BYTES) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `The workflow file is larger than ${MAX_WORKFLOW_BYTES} bytes.`);
  }
  return parseWorkflowGraph(text);
}
function locateInQueue(queue, promptId) {
  const idOf = (entry) => {
    const row = entry;
    return Array.isArray(entry) && typeof row[1] === "string" ? row[1] : void 0;
  };
  if ((queue.queue_running ?? []).some((entry) => idOf(entry) === promptId)) return { state: "running", ahead: 0 };
  const pending = queue.queue_pending ?? [];
  const index = pending.findIndex((entry) => idOf(entry) === promptId);
  if (index >= 0) return { state: "pending", ahead: index + (queue.queue_running ?? []).length };
  return { state: "absent", ahead: 0 };
}
var OUTPUT_KEYS = {
  image: ["images"],
  video: ["gifs", "videos", "images"]
};
function collectOutputs(history, kind) {
  const keys = OUTPUT_KEYS[kind];
  return Object.values(history.outputs ?? {}).flatMap((output) => keys.flatMap((key) => output[key] ?? []));
}
function sleep(ms) {
  return new Promise((resolve2) => {
    setTimeout(resolve2, ms).unref?.();
  });
}
async function cancelPrompt(endpoint, promptId) {
  try {
    const queue = await comfyJson(endpoint, "/queue");
    const location = locateInQueue(queue, promptId);
    if (location.state === "running") {
      await comfyRequest(endpoint, "/interrupt", { method: "POST", body: {} });
    } else if (location.state === "pending") {
      await comfyRequest(endpoint, "/queue", { method: "POST", body: { delete: [promptId] } });
    }
  } catch {
  }
}
async function runGeneration(id, args, progressToken, kind) {
  const isVideo = kind === "video";
  const limits = isVideo ? { perRun: MAX_VIDEOS_PER_RUN, perFile: MAX_VIDEO_BYTES, perTotal: MAX_VIDEO_RUN_BYTES, defaultTimeout: DEFAULT_VIDEO_TIMEOUT_MS, noun: "video", fallbackName: "video.mp4" } : { perRun: MAX_IMAGES_PER_RUN, perFile: MAX_IMAGE_BYTES, perTotal: MAX_RUN_BYTES, defaultTimeout: DEFAULT_RUN_TIMEOUT_MS, noun: "image", fallbackName: "image.png" };
  const resolved = currentEndpoint();
  if (!resolved.ok) return toolError(id, resolved.reason);
  const { endpoint } = resolved;
  if (activeRuns.size >= MAX_CONCURRENT_RUNS) {
    return toolError(id, `${MAX_CONCURRENT_RUNS} generations are already in flight. Wait for one to finish before starting another.`);
  }
  const run = { cancelled: false };
  activeRuns.set(id, run);
  const progress = (step, total, message) => {
    if (progressToken === void 0) return;
    send({ jsonrpc: "2.0", method: "notifications/progress", params: { progressToken, progress: step, total, message } });
  };
  try {
    let root;
    try {
      root = workspaceRoot();
    } catch (error) {
      return toolError(id, error instanceof Error ? error.message : "No workspace root is available.");
    }
    const timeoutMs = typeof args.timeoutMs === "number" && Number.isFinite(args.timeoutMs) ? Math.max(POLL_INTERVAL_MS, Math.min(MAX_RUN_TIMEOUT_MS, Math.floor(args.timeoutMs))) : limits.defaultTimeout;
    const usingWorkflow = typeof args.workflow === "string" && args.workflow.trim().length > 0;
    if (isVideo && !usingWorkflow) {
      return toolError(
        id,
        `A 'workflow' is required for video. Export an API-format workflow from ComfyUI into ${WORKFLOW_DIR.join("/")} and pass its name \u2014 comfy_list_workflows shows what is there. There is no built-in video graph because each video model needs its own node layout.`
      );
    }
    let defaultCheckpoint = "";
    if (!usingWorkflow) {
      try {
        defaultCheckpoint = (await listCheckpoints(endpoint))[0] ?? "";
      } catch (error) {
        return toolError(id, error instanceof Error ? error.message : "ComfyUI could not be reached.");
      }
    }
    let graph;
    let request;
    let placeholdersReplaced = [];
    const runId = (0, import_node_crypto2.randomUUID)();
    try {
      request = isVideo ? normaliseVideoRequest(args) : normaliseImageRequest(args, usingWorkflow ? typeof args.checkpoint === "string" ? args.checkpoint : "-" : defaultCheckpoint);
      if (usingWorkflow) {
        const loaded = await loadWorkflow(String(args.workflow));
        const substituted = applyWorkflowPlaceholders(loaded, request);
        graph = substituted.graph;
        placeholdersReplaced = substituted.replaced;
      } else {
        graph = buildTextToImageGraph(request, `connect/${runId.slice(0, 8)}`);
      }
    } catch (error) {
      return toolError(id, error instanceof Error ? error.message : "The request could not be turned into a ComfyUI graph.");
    }
    progress(0, 4, "Submitting to ComfyUI");
    let submitted;
    try {
      submitted = await comfyJson(endpoint, "/prompt", { method: "POST", body: { prompt: graph, client_id: clientId } });
    } catch (error) {
      return toolError(id, error instanceof Error ? error.message : "ComfyUI refused the prompt.");
    }
    const promptId = typeof submitted.prompt_id === "string" ? submitted.prompt_id : void 0;
    if (!promptId) {
      const detail = JSON.stringify(submitted.node_errors ?? submitted.error ?? {}).slice(0, 1e3);
      return toolError(id, `ComfyUI rejected the workflow: ${detail}`);
    }
    run.promptId = promptId;
    const deadline = Date.now() + timeoutMs;
    let missingPolls = 0;
    let history;
    let lastMessage = "";
    while (true) {
      if (run.cancelled) {
        await cancelPrompt(endpoint, promptId);
        return toolError(id, "The generation was cancelled.");
      }
      if (Date.now() > deadline) {
        await cancelPrompt(endpoint, promptId);
        return toolError(id, `The generation did not finish within ${timeoutMs}ms and was cancelled.`);
      }
      const historyMap = await comfyJson(endpoint, `/history/${encodeURIComponent(promptId)}`).catch(() => ({}));
      const entry = historyMap[promptId];
      if (entry && (entry.outputs || entry.status?.completed === true || typeof entry.status?.status_str === "string")) {
        history = entry;
        break;
      }
      const queue = await comfyJson(endpoint, "/queue").catch(() => ({}));
      const location = locateInQueue(queue, promptId);
      if (location.state === "absent") {
        missingPolls += 1;
        if (missingPolls >= MAX_MISSING_POLLS) {
          return toolError(id, "ComfyUI no longer knows about this run. It was most likely restarted while the image was generating.");
        }
      } else {
        missingPolls = 0;
        const message = location.state === "running" ? "Generating" : `Queued (${location.ahead} ahead)`;
        if (message !== lastMessage) lastMessage = message;
        progress(location.state === "running" ? 2 : 1, 4, message);
      }
      await sleep(POLL_INTERVAL_MS);
    }
    const statusText = typeof history.status?.status_str === "string" ? history.status.status_str : "";
    const images = collectOutputs(history, kind);
    if (statusText === "error" || images.length === 0 && history.status?.completed !== true) {
      const detail = JSON.stringify(history.status?.messages ?? statusText).slice(0, 1e3);
      return toolError(id, `ComfyUI reported the run failed: ${detail}`);
    }
    if (images.length === 0) {
      const seen = [...new Set(Object.values(history.outputs ?? {}).flatMap((output) => Object.keys(output ?? {})))];
      const expected = OUTPUT_KEYS[kind].join(", ");
      return toolError(
        id,
        seen.length === 0 ? `The run finished but produced no output. A workflow needs a save node (${kind === "video" ? "VHS_VideoCombine or SaveAnimatedWEBP" : "SaveImage"}) for its result to be retrievable.` : `The run finished and ComfyUI returned output under ${seen.join(", ")}, but this server reads ${expected}. The file is in ComfyUI's output folder; report these key names so the server can be taught to read them.`
      );
    }
    progress(3, 4, `Saving ${images.length} ${limits.noun}(s)`);
    const relativeDir = virtualDataPath("comfy", runId);
    let outputDir;
    try {
      outputDir = import_node_path.default.join(await comfyOutputRoot(root), runId);
      await (0, import_promises2.mkdir)(outputDir, { recursive: true });
    } catch (error) {
      return toolError(id, `COMFY_SAVE_FAILED: the output folder could not be created (${error.code ?? "UNKNOWN"}).`);
    }
    const saved = [];
    const warnings = [];
    let totalBytes = 0;
    let index = 0;
    for (const image of images) {
      if (saved.length >= limits.perRun) {
        warnings.push(`Only the first ${limits.perRun} ${limits.noun}(s) were saved.`);
        break;
      }
      if (run.cancelled) return toolError(id, `The generation was cancelled while its ${limits.noun}s were being saved.`);
      const filename = typeof image.filename === "string" ? image.filename : "";
      if (filename.length === 0) continue;
      const query = new URLSearchParams({
        filename,
        subfolder: typeof image.subfolder === "string" ? image.subfolder : "",
        type: typeof image.type === "string" ? image.type : "output"
      });
      let bytes;
      try {
        const response = await comfyRequest(endpoint, `/view?${query.toString()}`, { timeoutMs: DOWNLOAD_TIMEOUT_MS });
        if (!response.ok) {
          warnings.push(`ComfyUI answered ${response.status} when fetching one image.`);
          continue;
        }
        bytes = new Uint8Array(await response.arrayBuffer());
      } catch (error) {
        warnings.push(error instanceof Error ? error.message : "One image could not be fetched.");
        continue;
      }
      if (bytes.byteLength > limits.perFile) {
        warnings.push(`One ${limits.noun} was larger than ${limits.perFile} bytes and was skipped.`);
        continue;
      }
      if (totalBytes + bytes.byteLength > limits.perTotal) {
        warnings.push(`The run exceeded ${limits.perTotal} bytes; the remaining ${limits.noun}s were skipped.`);
        break;
      }
      index += 1;
      const localName = `${String(index).padStart(2, "0")}-${safeFileName(filename, limits.fallbackName)}`;
      try {
        await (0, import_promises2.writeFile)(import_node_path.default.join(outputDir, localName), bytes);
      } catch (error) {
        warnings.push(`One ${limits.noun} could not be written (${error.code ?? "UNKNOWN"}).`);
        continue;
      }
      totalBytes += bytes.byteLength;
      saved.push({ path: `${relativeDir}/${localName}`, bytes: bytes.byteLength });
    }
    if (saved.length === 0) {
      return toolError(id, `No ${limits.noun} could be saved. ${warnings.join(" ")}`.trim());
    }
    progress(4, 4, "Done");
    return toolText(id, JSON.stringify({
      runId,
      directory: relativeDir,
      // Named for what it holds. A caller parsing `images` for a video run would
      // be reading the right array under a word that says it is not one.
      [isVideo ? "videos" : "images"]: saved,
      frames: isVideo ? request.frames : void 0,
      fps: isVideo ? request.fps : void 0,
      checkpoint: usingWorkflow ? void 0 : request.checkpoint,
      workflow: usingWorkflow ? safeFileName(String(args.workflow), "") : void 0,
      placeholdersReplaced: usingWorkflow ? placeholdersReplaced : void 0,
      seed: request.seed,
      warnings: warnings.length > 0 ? warnings : void 0
    }, null, 2));
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "The generation failed.");
  } finally {
    activeRuns.delete(id);
  }
}
async function handleComfyUiServerMessage(message) {
  if (message.method === void 0 && message.id !== void 0 && message.id !== null) {
    const resolve2 = pendingServerRequests.get(message.id);
    if (resolve2) {
      pendingServerRequests.delete(message.id);
      resolve2(message.result);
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
      serverInfo: { name: "connect-local-comfyui-image", version: "1.0.0" }
    });
  }
  if (method === "notifications/initialized" || method === "notifications/roots/list_changed") {
    await refreshRoots();
    return;
  }
  if (method === "tools/list") return reply(id, { tools: TOOLS });
  if (method === "notifications/cancelled") {
    const requestId = params?.requestId;
    if (typeof requestId === "string" || typeof requestId === "number") {
      const run = activeRuns.get(requestId);
      if (run) run.cancelled = true;
    }
    return;
  }
  if (method === "tools/call") {
    const name = params?.name;
    const args = params?.arguments ?? {};
    const meta = params?._meta;
    const progressToken = typeof meta?.progressToken === "string" || typeof meta?.progressToken === "number" ? meta.progressToken : void 0;
    if (typeof name !== "string") return toolError(id, "A tool name is required.");
    if (roots.length === 0) await refreshRoots();
    if (name === "comfy_status") return toolStatus(id);
    if (name === "comfy_list_workflows") return toolListWorkflows(id);
    if (name === "comfy_generate_image") return runGeneration(id, args, progressToken, "image");
    if (name === "comfy_generate_video") return runGeneration(id, args, progressToken, "video");
    return toolError(id, `Unknown tool: ${name}`);
  }
  if (id !== void 0 && id !== null) {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${String(method)}` } });
  }
}
function startComfyUiServerStdio() {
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
      if (message && typeof message === "object") void handleComfyUiServerMessage(message);
    }
  });
}
if (require.main === module) startComfyUiServerStdio();
// Annotate the CommonJS export names for ESM import in node:
0 && (module.exports = {
  DEFAULT_COMFYUI_ENDPOINT,
  configureComfyUiServer,
  handleComfyUiServerMessage,
  resetComfyUiServerState,
  setComfyUiFetch,
  setComfyUiServerEmit,
  startComfyUiServerStdio
});
