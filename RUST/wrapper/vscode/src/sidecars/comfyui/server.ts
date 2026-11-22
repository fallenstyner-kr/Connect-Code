/**
 * ComfyUI MCP server — image and video (GUI_Plan 45 §4, stages S2·S3).
 *
 * ## Why one server and not two
 *
 * The plan's diagram draws Image MCP and Video MCP as separate boxes. They are one here.
 * Submit, poll, cancel, download and path containment are identical for both, and the module
 * keeps its run table in module scope — so a second server means either a second copy of ~700
 * lines or a factory refactor of a tested file. The four things that genuinely differ (request
 * bounds, whether a built-in graph exists, which output keys carry the result, and how big and
 * slow it may be) are a `RunKind` parameter instead.
 *
 * The cost is recorded: the two cannot be enabled or disabled independently. If that is ever
 * needed, the split is a factory around this module, not a copy of it.
 *
 * ## What this is, and what it deliberately is not
 *
 * It is a local stdio MCP server that drives a ComfyUI instance the user
 * already runs. It is **not** a bundled ComfyUI: model weights alone are
 * several gigabytes, and a user who wants local GPU generation has already
 * installed it. So this connects to a running instance and, when there is none,
 * says so in a sentence rather than failing at the first tool call.
 *
 * ## Three properties that are structural rather than configured
 *
 *  - **Loopback only.** The endpoint is produced by `resolveComfyUiEndpoint`
 *    and nothing else. A remote address is refused at that one function, so a
 *    prompt cannot be sent off the machine even if the setting says otherwise.
 *  - **No supply chain.** Only the global `fetch` is used. Per-step progress
 *    would want ComfyUI's WebSocket, but Node 20 (this project's floor) has no
 *    global `WebSocket`, and bundling undici into the sidecar would put a
 *    third-party package back in the artifact this strategy exists to keep
 *    first-party. Progress is therefore queued → running → saving, and the
 *    coarser granularity is recorded as a limitation rather than papered over.
 *  - **Artifacts land in the app's data folder** (1.8.0: `<data>/workspaces/<…>/comfy/<runId>`, shown as
 *    `connect-data:comfy/<runId>/…`; before 1.8.0 inside the workspace). Filenames come back from ComfyUI
 *    and are treated as untrusted input: only the basename survives, only safe
 *    characters survive that, and the write path is rebuilt from the run
 *    directory. A compromised local ComfyUI answering `../../.ssh/authorized_keys`
 *    writes a file called `.ssh_authorized_keys` inside the run directory.
 *
 * ## Long-running discipline (§4.3-3)
 *
 * A generation takes seconds to minutes, which every other bundled server does
 * not. Hence: progress notifications that double as a heartbeat, an overall
 * deadline, a concurrency cap, detection of a prompt that vanished (ComfyUI
 * restarted mid-run), and cancellation that distinguishes *running* from
 * *pending* — `/interrupt` stops whatever is currently on the GPU, so sending it
 * for a prompt that is still queued would kill somebody else's job.
 */

import { mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import path from "node:path";
import { resolveComfyUiEndpoint, COMFYUI_ENDPOINT_ENV, DEFAULT_COMFYUI_ENDPOINT } from "../../engine/mcp/ComfyUiEndpoint.js";
import { findWorkspaceDataDir, statePathsForDataDir } from "../../engine/runtime/WorkspaceDataPaths.js";
import { virtualDataPath } from "../../engine/tools/impls/workspacePathGuard.js";
import {
  applyWorkflowPlaceholders,
  buildTextToImageGraph,
  ComfyGraphError,
  normaliseImageRequest,
  normaliseVideoRequest,
  parseWorkflowGraph,
  SAMPLERS,
  SCHEDULERS,
  VIDEO_LIMITS,
  type ComfyGraph,
} from "./graph.js";

const PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/*
 * Generated images and videos land in this workspace's central data folder, `<data>/workspaces/<slug>-<key>/comfy/<runId>/`
 * (1.8.0 S5, decision 5) — never in the workspace. The host hands the folder over (`configureComfyUiServer({ dataDir })` in
 * process, `CONNECT_CODE_WORKSPACE_DATA_DIR` for a child); otherwise the resolver's answer for `roots[0]`. Results name the files
 * `connect-data:comfy/<runId>/…` (read-only for the model through read_file / read_media_file).
 */
/** Directory the user drops API-format workflow exports into. It stays in the workspace: the user owns these files (decision 2). */
const WORKFLOW_DIR = [".connect-code", "comfy-workflows"];

const HTTP_TIMEOUT_MS = 15_000;
const DOWNLOAD_TIMEOUT_MS = 60_000;
const POLL_INTERVAL_MS = 1_000;
const DEFAULT_RUN_TIMEOUT_MS = 10 * 60_000;
const MAX_RUN_TIMEOUT_MS = 30 * 60_000;
/**
 * How many polls may find the prompt in neither the queue nor the history
 * before the run is called lost. More than one because the two reads are not
 * atomic: a prompt that has just left the queue can briefly be in neither.
 */
const MAX_MISSING_POLLS = 5;
/** Concurrency cap (§4.3-3 "큐 상한"). ComfyUI runs one prompt at a time anyway. */
const MAX_CONCURRENT_RUNS = 2;
const MAX_IMAGES_PER_RUN = 16;
const MAX_IMAGE_BYTES = 32 * 1024 * 1024;
const MAX_RUN_BYTES = 128 * 1024 * 1024;

/*
 * Video (GUI_Plan 45 §4, stage S3).
 *
 * The same run discipline, different numbers. A video file is one artifact
 * instead of a batch, and it is one to two orders of magnitude larger; the
 * default deadline is longer because a 49-frame Wan run on consumer hardware
 * routinely takes several minutes, which the image default would abandon
 * halfway through.
 */
const MAX_VIDEOS_PER_RUN = 4;
const MAX_VIDEO_BYTES = 512 * 1024 * 1024;
const MAX_VIDEO_RUN_BYTES = 1024 * 1024 * 1024;
const DEFAULT_VIDEO_TIMEOUT_MS = 20 * 60_000;
const MAX_WORKFLOW_BYTES = 1024 * 1024;
const MAX_LISTED_WORKFLOWS = 200;

interface JsonRpcMessage {
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: unknown;
}

/**
 * The subset of `Response` this server uses.
 *
 * Declared rather than reusing the DOM type so a test can supply a plain object
 * instead of constructing a real `Response`, and so the seam cannot quietly grow
 * a dependency on some other part of the fetch API.
 */
export interface ComfyHttpResponse {
  ok: boolean;
  status: number;
  text(): Promise<string>;
  arrayBuffer(): Promise<ArrayBuffer>;
}

export type ComfyFetch = (
  url: string,
  init?: { method?: string; headers?: Record<string, string>; body?: string; signal?: AbortSignal },
) => Promise<ComfyHttpResponse>;

type Emit = (message: Record<string, unknown>) => void;

/**
 * Which kind of run this is.
 *
 * Image and video differ in four measurable ways — the request bounds, whether
 * a built-in graph exists, which output keys carry the result, and how big and
 * slow the result is allowed to be. Everything else (submit, poll, cancel,
 * download, path containment) is identical, so the run loop takes this instead
 * of being written twice. A second copy is how the transport and the
 * cancellation rules drift apart, and this file's whole value is that they do
 * not.
 */
type RunKind = "image" | "video";

interface RunState {
  promptId?: string;
  cancelled: boolean;
}

let emit: Emit = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
let httpFetch: ComfyFetch = (url, init) => fetch(url, init);
let roots: string[] = [];
let nextId = 1;
let endpointOverride: string | undefined;
const pendingServerRequests = new Map<string | number, (value: unknown) => void>();
/** Keyed by the JSON-RPC request id, which is what `notifications/cancelled` carries. */
const activeRuns = new Map<string | number, RunState>();
const clientId = randomUUID();

export function setComfyUiServerEmit(next: Emit): void {
  emit = next;
}

/** Test seam. `undefined` restores the global `fetch`. */
export function setComfyUiFetch(next: ComfyFetch | undefined): void {
  httpFetch = next ?? ((url, init) => fetch(url, init));
}

/**
 * Host-supplied endpoint, for the in-process route.
 *
 * The child-process route reads {@link COMFYUI_ENDPOINT_ENV} instead. Both are
 * validated by the same function below, so neither can introduce an endpoint the
 * other would refuse.
 */
export function configureComfyUiServer(options: { endpoint?: string; dataDir?: string }): void {
  endpointOverride = options.endpoint;
  dataDirOverride = options.dataDir;
}

/** Host-supplied central data folder for the in-process route (1.8.0 S5). */
let dataDirOverride: string | undefined;

/** `<data dir>/comfy` — the host's folder when it gave one, else the resolver's for the first root. Never the workspace. */
async function comfyOutputRoot(root: string): Promise<string> {
  if (dataDirOverride && path.isAbsolute(dataDirOverride)) return statePathsForDataDir(dataDirOverride).comfy;
  return statePathsForDataDir((await findWorkspaceDataDir(root)).dir).comfy;
}

export function resetComfyUiServerState(): void {
  roots = [];
  nextId = 1;
  pendingServerRequests.clear();
  activeRuns.clear();
}

function send(message: Record<string, unknown>): void {
  emit(message);
}

function reply(id: unknown, result: unknown): void {
  send({ jsonrpc: "2.0", id, result });
}

function toolText(id: unknown, text: string): void {
  reply(id, { content: [{ type: "text", text }], isError: false });
}

function toolError(id: unknown, message: string): void {
  reply(id, { content: [{ type: "text", text: message }], isError: true });
}

/**
 * The endpoint for this session, or the reason there is none.
 *
 * Resolved on every use rather than cached: the in-process host can reconfigure
 * between sessions, and a cached value would outlive the setting that produced it.
 */
function currentEndpoint(): { ok: true; endpoint: string } | { ok: false; reason: string } {
  return resolveComfyUiEndpoint(endpointOverride ?? process.env[COMFYUI_ENDPOINT_ENV]);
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
      // A root that cannot be parsed is skipped; the tool call then says no
      // workspace root is available, which is the safe direction.
    }
  }
  roots = resolved;
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

/**
 * 메시지에 코드를 함께 적는다 — `ComfyGraphError` 와 같은 모양이다 (98회차 F98-4).
 *
 * 두 오류 클래스가 갈라져 있었다. 그래프 쪽은 `${code}: ${detail}` 이었는데 HTTP 쪽은
 * 세부만 보냈다. 이 프로세스에는 화면 언어가 없으므로 문구는 영어일 수밖에 없고, 그것을
 * 사용자의 말로 옮기는 일은 렌더러의 표(`sidecarErrorText`)가 한다 — 그 표가 붙잡을
 * 손잡이가 바로 이 코드다. 실측(1.6.13): ComfyUI 가 꺼진 상태로 이미지를 요청하자
 * "ComfyUI did not answer at http://127.0.0.1:8188 …" 만 나왔고 `COMFY_UNREACHABLE` 은
 * 어디에도 없어, 한국어로 옮길 근거가 화면에 닿지 않았다.
 */
class ComfyHttpError extends Error {
  constructor(readonly code: string, detail: string) {
    super(`${code}: ${detail}`);
    this.name = "ComfyHttpError";
  }
}

/**
 * One request to ComfyUI, bounded.
 *
 * The unreachable case gets its own code because it is the single most likely
 * failure — ComfyUI is not running — and it deserves an instruction, not a
 * stack trace.
 */
async function comfyRequest(
  endpoint: string,
  route: string,
  init: { method?: string; body?: unknown; timeoutMs?: number } = {},
): Promise<ComfyHttpResponse> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), init.timeoutMs ?? HTTP_TIMEOUT_MS);
  try {
    return await httpFetch(`${endpoint}${route}`, {
      method: init.method ?? "GET",
      headers: init.body === undefined ? {} : { "content-type": "application/json" },
      body: init.body === undefined ? undefined : JSON.stringify(init.body),
      signal: controller.signal,
    });
  } catch (error) {
    throw new ComfyHttpError(
      "COMFY_UNREACHABLE",
      `ComfyUI did not answer at ${endpoint}. Start ComfyUI (its console prints this address) and try again.` +
        ` [${error instanceof Error ? error.name : "error"}]`,
    );
  } finally {
    clearTimeout(timer);
  }
}

async function comfyJson<T>(endpoint: string, route: string, init: { method?: string; body?: unknown; timeoutMs?: number } = {}): Promise<T> {
  const response = await comfyRequest(endpoint, route, init);
  const text = await response.text().catch(() => "");
  if (!response.ok) {
    throw new ComfyHttpError("COMFY_REQUEST_FAILED", `ComfyUI answered ${response.status} for ${route}: ${text.slice(0, 500)}`);
  }
  if (text.trim().length === 0) return {} as T;
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new ComfyHttpError("COMFY_BAD_RESPONSE", `ComfyUI returned a non-JSON body for ${route}.`);
  }
}

// ---------------------------------------------------------------------------
// Workspace paths
// ---------------------------------------------------------------------------

function workspaceRoot(): string {
  if (roots.length === 0) {
    throw new ComfyHttpError("COMFY_NO_WORKSPACE", "No workspace root is available to this server, so there is nowhere to save images.");
  }
  return roots[0];
}

/**
 * Make one path component out of an untrusted filename.
 *
 * `basename` first so a directory traversal loses its separators, then an
 * allowlist so what remains cannot be a device name fragment, a control
 * character, or a leading dot that hides the file.
 */
function safeFileName(raw: string, fallback: string): string {
  const base = path.basename(raw).replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^\.+/, "").slice(0, 80);
  return base.length > 0 ? base : fallback;
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

const TOOLS = [
  {
    name: "comfy_status",
    description: "Report whether the local ComfyUI backend is reachable, and list the checkpoints it can load.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "comfy_list_workflows",
    description: "List API-format ComfyUI workflow files saved under .connect-code/comfy-workflows in the workspace.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "comfy_generate_image",
    description:
      "Generate images with the local ComfyUI backend and save them in the app's data folder (not the workspace); the result lists read-only connect-data:comfy/… paths that read_media_file can open. Uses a built-in Stable Diffusion text-to-image graph, or a named workflow file for other model families (FLUX, video).",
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
        timeoutMs: { type: "number", description: `Overall deadline for the run. Default ${DEFAULT_RUN_TIMEOUT_MS}, maximum ${MAX_RUN_TIMEOUT_MS}.` },
      },
      required: ["prompt"],
    },
  },
  {
    name: "comfy_generate_video",
    description:
      "Generate a video with the local ComfyUI backend and save it in the app's data folder (not the workspace) under a read-only connect-data:comfy/… path. Requires a named API-format workflow from comfy_list_workflows — each video model (Wan, Hunyuan, AnimateDiff, SVD) needs its own node layout, so there is no built-in graph.",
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
        timeoutMs: { type: "number", description: `Overall deadline. Default ${DEFAULT_VIDEO_TIMEOUT_MS}, maximum ${MAX_RUN_TIMEOUT_MS}.` },
      },
      required: ["prompt", "workflow"],
    },
  },
];

interface ObjectInfoResponse {
  CheckpointLoaderSimple?: { input?: { required?: { ckpt_name?: unknown[] } } };
}

/** Checkpoint names ComfyUI reports it can load, newest install order preserved. */
async function listCheckpoints(endpoint: string): Promise<string[]> {
  const info = await comfyJson<ObjectInfoResponse>(endpoint, "/object_info/CheckpointLoaderSimple");
  const candidate = info.CheckpointLoaderSimple?.input?.required?.ckpt_name?.[0];
  if (!Array.isArray(candidate)) return [];
  return candidate.filter((entry): entry is string => typeof entry === "string");
}

async function toolStatus(id: unknown): Promise<void> {
  const resolved = currentEndpoint();
  if (!resolved.ok) return toolError(id, resolved.reason);
  const { endpoint } = resolved;

  interface SystemStats {
    system?: { comfyui_version?: unknown; python_version?: unknown };
    devices?: Array<{ name?: unknown; type?: unknown; vram_total?: unknown; vram_free?: unknown }>;
  }
  let stats: SystemStats;
  try {
    stats = await comfyJson<SystemStats>(endpoint, "/system_stats");
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "ComfyUI could not be reached.");
  }

  // Only named fields are echoed. `/system_stats` also carries the interpreter
  // path and command line, which would put the user's account name and install
  // layout into a model's context for no diagnostic gain.
  const devices = (stats.devices ?? []).slice(0, 8).map((device) => ({
    name: typeof device.name === "string" ? device.name : "unknown",
    type: typeof device.type === "string" ? device.type : "unknown",
    vramTotal: typeof device.vram_total === "number" ? device.vram_total : undefined,
    vramFree: typeof device.vram_free === "number" ? device.vram_free : undefined,
  }));

  let checkpoints: string[] = [];
  let checkpointError: string | undefined;
  try {
    checkpoints = await listCheckpoints(endpoint);
  } catch (error) {
    checkpointError = error instanceof Error ? error.message : "The checkpoint list could not be read.";
  }

  return toolText(id, JSON.stringify({
    reachable: true,
    endpoint,
    comfyuiVersion: typeof stats.system?.comfyui_version === "string" ? stats.system.comfyui_version : undefined,
    devices,
    checkpoints: checkpoints.slice(0, 100),
    checkpointCount: checkpoints.length,
    checkpointError,
    note: checkpoints.length === 0 && !checkpointError
      ? "ComfyUI is running but reports no checkpoints. Put a model file in its models/checkpoints directory, or use a workflow file."
      : undefined,
  }, null, 2));
}

async function toolListWorkflows(id: unknown): Promise<void> {
  let dir: string;
  try {
    dir = path.join(workspaceRoot(), ...WORKFLOW_DIR);
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "No workspace root is available.");
  }
  let names: string[];
  try {
    names = await readdir(dir);
  } catch {
    return toolText(id, JSON.stringify({
      directory: WORKFLOW_DIR.join("/"),
      workflows: [],
      note: `No workflow directory yet. Create ${WORKFLOW_DIR.join("/")} in the workspace and save ComfyUI exports there with 'Save (API format)'.`,
    }, null, 2));
  }
  const workflows = names.filter((name) => name.toLowerCase().endsWith(".json")).sort().slice(0, MAX_LISTED_WORKFLOWS);
  return toolText(id, JSON.stringify({ directory: WORKFLOW_DIR.join("/"), workflows, count: workflows.length }, null, 2));
}

/** Read one workflow file by name, refusing anything that is not a plain file in that directory. */
async function loadWorkflow(name: string): Promise<ComfyGraph> {
  const safe = safeFileName(name, "");
  if (safe.length === 0 || !safe.toLowerCase().endsWith(".json")) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "'workflow' must be the name of a .json file listed by comfy_list_workflows.");
  }
  const file = path.join(workspaceRoot(), ...WORKFLOW_DIR, safe);
  let text: string;
  try {
    text = await readFile(file, "utf8");
  } catch {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `No workflow named '${safe}' in ${WORKFLOW_DIR.join("/")}. Use comfy_list_workflows to see what is there.`);
  }
  if (text.length > MAX_WORKFLOW_BYTES) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `The workflow file is larger than ${MAX_WORKFLOW_BYTES} bytes.`);
  }
  return parseWorkflowGraph(text);
}

interface QueueEntry {
  0: number;
  1: string;
}

interface QueueResponse {
  queue_running?: unknown[];
  queue_pending?: unknown[];
}

/** Where our prompt is right now, read from ComfyUI's queue. */
function locateInQueue(queue: QueueResponse, promptId: string): { state: "running" | "pending" | "absent"; ahead: number } {
  const idOf = (entry: unknown): string | undefined => {
    const row = entry as Partial<QueueEntry>;
    return Array.isArray(entry) && typeof row[1] === "string" ? row[1] : undefined;
  };
  if ((queue.queue_running ?? []).some((entry) => idOf(entry) === promptId)) return { state: "running", ahead: 0 };
  const pending = queue.queue_pending ?? [];
  const index = pending.findIndex((entry) => idOf(entry) === promptId);
  if (index >= 0) return { state: "pending", ahead: index + (queue.queue_running ?? []).length };
  return { state: "absent", ahead: 0 };
}

/** One retrievable artifact as ComfyUI describes it in `/history`. */
interface ComfyOutputRef { filename?: unknown; subfolder?: unknown; type?: unknown }

/**
 * ComfyUI does not put video under `images`.
 *
 * `SaveAnimatedWEBP` writes to `images`, but `VHS_VideoCombine` — what almost
 * every Wan/Hunyuan/AnimateDiff workflow ends with — writes to `gifs`, and some
 * nodes use `videos`. Reading only `images` would report "the run produced no
 * output" for a run that produced exactly what was asked for, with the file
 * sitting in ComfyUI's output directory.
 */
interface HistoryEntry {
  status?: { status_str?: unknown; completed?: unknown; messages?: unknown };
  outputs?: Record<string, {
    images?: ComfyOutputRef[];
    gifs?: ComfyOutputRef[];
    videos?: ComfyOutputRef[];
  }>;
}

/** Artifact keys to read, per run kind. */
const OUTPUT_KEYS = {
  image: ["images"],
  video: ["gifs", "videos", "images"],
} as const;

function collectOutputs(history: HistoryEntry, kind: RunKind): ComfyOutputRef[] {
  const keys = OUTPUT_KEYS[kind];
  return Object.values(history.outputs ?? {}).flatMap((output) =>
    keys.flatMap((key) => (output as Record<string, ComfyOutputRef[] | undefined>)[key] ?? []));
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms).unref?.();
  });
}

/** Stop a prompt the right way for where it currently is (see the file header). */
async function cancelPrompt(endpoint: string, promptId: string): Promise<void> {
  try {
    const queue = await comfyJson<QueueResponse>(endpoint, "/queue");
    const location = locateInQueue(queue, promptId);
    if (location.state === "running") {
      await comfyRequest(endpoint, "/interrupt", { method: "POST", body: {} });
    } else if (location.state === "pending") {
      await comfyRequest(endpoint, "/queue", { method: "POST", body: { delete: [promptId] } });
    }
  } catch {
    // Best effort. The tool call is already being abandoned; a failure to tidy
    // up ComfyUI's queue must not replace the cancellation the caller asked for.
  }
}

async function runGeneration(id: unknown, args: Record<string, unknown>, progressToken: string | number | undefined, kind: RunKind): Promise<void> {
  const isVideo = kind === "video";
  const limits = isVideo
    ? { perRun: MAX_VIDEOS_PER_RUN, perFile: MAX_VIDEO_BYTES, perTotal: MAX_VIDEO_RUN_BYTES, defaultTimeout: DEFAULT_VIDEO_TIMEOUT_MS, noun: "video", fallbackName: "video.mp4" }
    : { perRun: MAX_IMAGES_PER_RUN, perFile: MAX_IMAGE_BYTES, perTotal: MAX_RUN_BYTES, defaultTimeout: DEFAULT_RUN_TIMEOUT_MS, noun: "image", fallbackName: "image.png" };
  const resolved = currentEndpoint();
  if (!resolved.ok) return toolError(id, resolved.reason);
  const { endpoint } = resolved;

  if (activeRuns.size >= MAX_CONCURRENT_RUNS) {
    return toolError(id, `${MAX_CONCURRENT_RUNS} generations are already in flight. Wait for one to finish before starting another.`);
  }

  const run: RunState = { cancelled: false };
  activeRuns.set(id as string | number, run);

  const progress = (step: number, total: number, message: string): void => {
    if (progressToken === undefined) return;
    send({ jsonrpc: "2.0", method: "notifications/progress", params: { progressToken, progress: step, total, message } });
  };

  try {
    let root: string;
    try {
      root = workspaceRoot();
    } catch (error) {
      return toolError(id, error instanceof Error ? error.message : "No workspace root is available.");
    }

    const timeoutMs = typeof args.timeoutMs === "number" && Number.isFinite(args.timeoutMs)
      ? Math.max(POLL_INTERVAL_MS, Math.min(MAX_RUN_TIMEOUT_MS, Math.floor(args.timeoutMs)))
      : limits.defaultTimeout;

    const usingWorkflow = typeof args.workflow === "string" && args.workflow.trim().length > 0;

    /*
     * A video run always comes from a workflow, and saying so here is the whole
     * of the difference. There is no built-in video graph and there will not be
     * one — Wan, Hunyuan, AnimateDiff and SVD each need different loader,
     * conditioning and sampler nodes, so a graph guessed from a checkpoint name
     * would fail inside ComfyUI as a node error instead of here as a sentence
     * naming the missing argument.
     */
    if (isVideo && !usingWorkflow) {
      return toolError(
        id,
        "A 'workflow' is required for video. Export an API-format workflow from ComfyUI into "
        + `${WORKFLOW_DIR.join("/")} and pass its name — comfy_list_workflows shows what is there. `
        + "There is no built-in video graph because each video model needs its own node layout.",
      );
    }

    // The checkpoint list is only needed for the built-in graph. A workflow file
    // names its own loader, and demanding a checkpoint there would refuse the
    // FLUX and video graphs this escape hatch exists for.
    let defaultCheckpoint = "";
    if (!usingWorkflow) {
      try {
        defaultCheckpoint = (await listCheckpoints(endpoint))[0] ?? "";
      } catch (error) {
        return toolError(id, error instanceof Error ? error.message : "ComfyUI could not be reached.");
      }
    }

    let graph: ComfyGraph;
    let request;
    let placeholdersReplaced: string[] = [];
    const runId = randomUUID();
    try {
      request = isVideo
        ? normaliseVideoRequest(args)
        : normaliseImageRequest(args, usingWorkflow ? (typeof args.checkpoint === "string" ? args.checkpoint : "-") : defaultCheckpoint);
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

    interface PromptResponse { prompt_id?: unknown; node_errors?: unknown; error?: unknown }
    let submitted: PromptResponse;
    try {
      submitted = await comfyJson<PromptResponse>(endpoint, "/prompt", { method: "POST", body: { prompt: graph, client_id: clientId } });
    } catch (error) {
      return toolError(id, error instanceof Error ? error.message : "ComfyUI refused the prompt.");
    }
    const promptId = typeof submitted.prompt_id === "string" ? submitted.prompt_id : undefined;
    if (!promptId) {
      // ComfyUI reports graph problems here rather than as an HTTP error, so the
      // detail is the only thing that says which node is wrong.
      const detail = JSON.stringify(submitted.node_errors ?? submitted.error ?? {}).slice(0, 1_000);
      return toolError(id, `ComfyUI rejected the workflow: ${detail}`);
    }
    run.promptId = promptId;

    const deadline = Date.now() + timeoutMs;
    let missingPolls = 0;
    let history: HistoryEntry | undefined;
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

      const historyMap = await comfyJson<Record<string, HistoryEntry>>(endpoint, `/history/${encodeURIComponent(promptId)}`).catch(() => ({} as Record<string, HistoryEntry>));
      const entry = historyMap[promptId];
      if (entry && (entry.outputs || entry.status?.completed === true || typeof entry.status?.status_str === "string")) {
        history = entry;
        break;
      }

      const queue = await comfyJson<QueueResponse>(endpoint, "/queue").catch(() => ({} as QueueResponse));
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
    if (statusText === "error" || (images.length === 0 && history.status?.completed !== true)) {
      const detail = JSON.stringify(history.status?.messages ?? statusText).slice(0, 1_000);
      return toolError(id, `ComfyUI reported the run failed: ${detail}`);
    }
    if (images.length === 0) {
      /*
       * Name the keys ComfyUI *did* return (GUI_Plan 45 §7.2).
       *
       * `OUTPUT_KEYS` is an assumption about node behaviour that cannot be
       * verified without a GPU and a real Wan/Hunyuan workflow — the one thing
       * the fake backend in the tests cannot answer. If it is wrong, the symptom
       * is this message, and "produced no output" sends the user looking for a
       * missing save node when the file is sitting in ComfyUI's output folder
       * under a key this build does not read.
       *
       * Key names only: they are node output labels (`gifs`, `images`), not
       * content, so this discloses nothing and turns an unverifiable assumption
       * into a self-diagnosing failure.
       */
      const seen = [...new Set(Object.values(history.outputs ?? {}).flatMap((output) => Object.keys(output ?? {})))];
      const expected = OUTPUT_KEYS[kind].join(", ");
      return toolError(
        id,
        seen.length === 0
          ? `The run finished but produced no output. A workflow needs a save node (${kind === "video" ? "VHS_VideoCombine or SaveAnimatedWEBP" : "SaveImage"}) for its result to be retrievable.`
          : `The run finished and ComfyUI returned output under ${seen.join(", ")}, but this server reads ${expected}. `
            + "The file is in ComfyUI's output folder; report these key names so the server can be taught to read them.",
      );
    }

    progress(3, 4, `Saving ${images.length} ${limits.noun}(s)`);

    const relativeDir = virtualDataPath("comfy", runId);
    let outputDir: string;
    try {
      outputDir = path.join(await comfyOutputRoot(root), runId);
      await mkdir(outputDir, { recursive: true });
    } catch (error) {
      // The fs message carries the absolute path (account name); keep the code only.
      return toolError(id, `COMFY_SAVE_FAILED: the output folder could not be created (${(error as { code?: string }).code ?? "UNKNOWN"}).`);
    }

    const saved: Array<{ path: string; bytes: number }> = [];
    const warnings: string[] = [];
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
        type: typeof image.type === "string" ? image.type : "output",
      });
      let bytes: Uint8Array;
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
        await writeFile(path.join(outputDir, localName), bytes);
      } catch (error) {
        warnings.push(`One ${limits.noun} could not be written (${(error as { code?: string }).code ?? "UNKNOWN"}).`);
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
      frames: isVideo ? (request as { frames?: number }).frames : undefined,
      fps: isVideo ? (request as { fps?: number }).fps : undefined,
      checkpoint: usingWorkflow ? undefined : request.checkpoint,
      workflow: usingWorkflow ? safeFileName(String(args.workflow), "") : undefined,
      placeholdersReplaced: usingWorkflow ? placeholdersReplaced : undefined,
      seed: request.seed,
      warnings: warnings.length > 0 ? warnings : undefined,
    }, null, 2));
  } catch (error) {
    return toolError(id, error instanceof Error ? error.message : "The generation failed.");
  } finally {
    activeRuns.delete(id as string | number);
  }
}

// ---------------------------------------------------------------------------
// Protocol
// ---------------------------------------------------------------------------

export async function handleComfyUiServerMessage(message: JsonRpcMessage): Promise<void> {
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
      serverInfo: { name: "connect-local-comfyui-image", version: "1.0.0" },
    });
  }

  if (method === "notifications/initialized" || method === "notifications/roots/list_changed") {
    await refreshRoots();
    return;
  }

  if (method === "tools/list") return reply(id, { tools: TOOLS });

  if (method === "notifications/cancelled") {
    // The client sends the JSON-RPC id of the request it is abandoning. Mark the
    // run and let the polling loop stop ComfyUI: doing the HTTP work here would
    // block the message pump the loop needs to keep running.
    const requestId = (params as { requestId?: unknown })?.requestId;
    if (typeof requestId === "string" || typeof requestId === "number") {
      const run = activeRuns.get(requestId);
      if (run) run.cancelled = true;
    }
    return;
  }

  if (method === "tools/call") {
    const name = (params as { name?: unknown })?.name;
    const args = ((params as { arguments?: unknown })?.arguments ?? {}) as Record<string, unknown>;
    const meta = (params as { _meta?: { progressToken?: unknown } })?._meta;
    const progressToken = typeof meta?.progressToken === "string" || typeof meta?.progressToken === "number" ? meta.progressToken : undefined;
    if (typeof name !== "string") return toolError(id, "A tool name is required.");
    if (roots.length === 0) await refreshRoots();

    if (name === "comfy_status") return toolStatus(id);
    if (name === "comfy_list_workflows") return toolListWorkflows(id);
    if (name === "comfy_generate_image") return runGeneration(id, args, progressToken, "image");
    if (name === "comfy_generate_video") return runGeneration(id, args, progressToken, "video");
    return toolError(id, `Unknown tool: ${name}`);
  }

  if (id !== undefined && id !== null) {
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${String(method)}` } });
  }
}

/** stdio entry point; only started when this module is the process entry. */
export function startComfyUiServerStdio(): void {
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
      if (message && typeof message === "object") void handleComfyUiServerMessage(message as JsonRpcMessage);
    }
  });
}

if ((require as unknown as { main?: unknown }).main === module) startComfyUiServerStdio();

/** Re-exported so a host can show the default without importing the endpoint module. */
export { DEFAULT_COMFYUI_ENDPOINT };
