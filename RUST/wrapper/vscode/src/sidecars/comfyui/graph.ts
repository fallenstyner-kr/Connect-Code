/**
 * Turning a tool call into a ComfyUI API-format prompt graph (GUI_Plan 45 §4).
 *
 * Split from `server.ts` because everything here is a pure function over plain
 * data: no socket, no filesystem, no protocol state. That is what lets the
 * riskiest part — the numbers and node wiring that decide what the GPU actually
 * runs — be asserted directly instead of through a fake HTTP server.
 *
 * ## Two ways to get a graph, and why both are needed
 *
 * The built-in graph covers Stable Diffusion 1.5 / SDXL checkpoints, which load
 * through `CheckpointLoaderSimple` and are what most installs have. It cannot
 * cover FLUX or a video model: those need different loader nodes, different
 * conditioning, and often a different sampler — a graph this module would have
 * to guess at from a checkpoint filename.
 *
 * So anything the built-in graph does not cover comes from the user's own
 * exported API-format workflow, with named placeholders substituted. That keeps
 * the app out of the business of tracking every model architecture, and it means
 * the user's working ComfyUI graph is the source of truth rather than a
 * re-implementation of it.
 */

/** ComfyUI API format: node id → `{class_type, inputs}`. */
export type ComfyNode = { class_type: string; inputs: Record<string, unknown> };
export type ComfyGraph = Record<string, ComfyNode>;

export class ComfyGraphError extends Error {
  constructor(readonly code: string, detail: string) {
    super(`${code}: ${detail}`);
    this.name = "ComfyGraphError";
  }
}

/**
 * Bounds on what one call may ask the GPU for.
 *
 * These are refusals, not clamps. A request for 8192×8192 that quietly becomes
 * 2048×2048 produces an image the caller did not ask for and cannot tell apart
 * from one it did; a refusal says which limit was hit.
 */
export const IMAGE_LIMITS = {
  minDimension: 64,
  maxDimension: 2048,
  /** Latent space is 8×-downsampled; a non-multiple would be silently rounded by ComfyUI. */
  dimensionStep: 8,
  maxSteps: 150,
  maxCfg: 30,
  maxBatch: 4,
  maxPromptChars: 8_000,
  /** 2^53-1: beyond this a JS number stops being an exact integer, so the seed would not round-trip. */
  maxSeed: 9_007_199_254_740_991,
} as const;

export interface ImageRequest {
  prompt: string;
  negativePrompt: string;
  checkpoint: string;
  width: number;
  height: number;
  steps: number;
  cfg: number;
  seed: number;
  batch: number;
  sampler: string;
  scheduler: string;
}

/**
 * Bounds for a video run (GUI_Plan 45 §4, stage S3).
 *
 * Deliberately tighter than the image limits in the dimensions that multiply.
 * A video is `frames` images, so the same 2048 ceiling that is merely large for
 * one still becomes minutes of GPU time and gigabytes of output when it is 240
 * of them. These are the numbers at which a mistyped argument is refused rather
 * than quietly occupying the GPU for an hour.
 */
export const VIDEO_LIMITS = {
  minDimension: 64,
  maxDimension: 1280,
  dimensionStep: 8,
  minFrames: 1,
  maxFrames: 240,
  minFps: 1,
  maxFps: 60,
} as const;

/**
 * A video request.
 *
 * It extends the image shape rather than replacing it because the sampler,
 * seed and prompt mean the same thing to a video graph — and because the
 * placeholder substitution below has to serve both without two copies.
 * `batch` stays at 1: batching whole videos is a way to exhaust VRAM, and a
 * caller who wants several can ask several times with different seeds.
 */
export interface VideoRequest extends ImageRequest {
  frames: number;
  fps: number;
}

/**
 * Samplers and schedulers this module will name in a graph.
 *
 * An allowlist rather than a pass-through: these strings land in a node input
 * that ComfyUI validates against its own enum, and forwarding an arbitrary one
 * turns a typo into an opaque `node_errors` payload from the server instead of
 * a sentence naming the accepted values.
 */
export const SAMPLERS: readonly string[] = [
  "euler", "euler_ancestral", "heun", "dpm_2", "dpm_2_ancestral",
  "lms", "dpm_fast", "dpm_adaptive", "dpmpp_2s_ancestral", "dpmpp_sde",
  "dpmpp_2m", "dpmpp_2m_sde", "dpmpp_3m_sde", "ddim", "uni_pc",
];

export const SCHEDULERS: readonly string[] = ["normal", "karras", "exponential", "sgm_uniform", "simple", "ddim_uniform", "beta"];

function requireInt(value: unknown, field: string, min: number, max: number, fallback: number): number {
  if (value === undefined || value === null) return fallback;
  if (typeof value !== "number" || !Number.isInteger(value)) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a whole number.`);
  }
  if (value < min || value > max) {
    throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be between ${min} and ${max}.`);
  }
  return value;
}

/** Validate and fill in one image request. Throws `ComfyGraphError` with a sentence a user can act on. */
export function normaliseImageRequest(args: Record<string, unknown>, defaultCheckpoint: string): ImageRequest {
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
  for (const [field, value] of [["width", width], ["height", height]] as const) {
    if (value % IMAGE_LIMITS.dimensionStep !== 0) {
      throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a multiple of ${IMAGE_LIMITS.dimensionStep}.`);
    }
  }

  const steps = requireInt(args.steps, "steps", 1, IMAGE_LIMITS.maxSteps, 20);
  const batch = requireInt(args.batch, "batch", 1, IMAGE_LIMITS.maxBatch, 1);
  const seed = requireInt(args.seed, "seed", 0, IMAGE_LIMITS.maxSeed, 0);

  let cfg = 7;
  if (args.cfg !== undefined && args.cfg !== null) {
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

/**
 * Validate and fill in one video request.
 *
 * There is no built-in video graph and there will not be one. Wan, Hunyuan,
 * AnimateDiff and SVD each need different loader, conditioning and sampler
 * nodes, and a graph guessed from a checkpoint filename would fail inside
 * ComfyUI with a node error rather than here with a sentence. So a video run
 * always comes from the user's own exported workflow, and this function's job
 * is only to bound the numbers that get substituted into it.
 *
 * That is also why no checkpoint is required: the workflow names its own
 * loader. Demanding one would refuse exactly the graphs this path exists for.
 */
export function normaliseVideoRequest(args: Record<string, unknown>): VideoRequest {
  /*
   * Width and height are withheld from the shared pass and validated below.
   *
   * Sharing them would let the *image* bounds speak first: a video asking for
   * 4096 was refused with "must be between 64 and 2048", quoting a ceiling that
   * has nothing to do with video and is not even the one that applies (video
   * stops at 1280). A refusal that names the wrong limit sends the caller to
   * try 2048, which is also refused.
   */
  const base = normaliseImageRequest({ ...args, batch: 1, width: undefined, height: undefined }, "-");

  const width = requireInt(args.width, "width", VIDEO_LIMITS.minDimension, VIDEO_LIMITS.maxDimension, 832);
  const height = requireInt(args.height, "height", VIDEO_LIMITS.minDimension, VIDEO_LIMITS.maxDimension, 480);
  for (const [field, value] of [["width", width], ["height", height]] as const) {
    if (value % VIDEO_LIMITS.dimensionStep !== 0) {
      throw new ComfyGraphError("COMFY_BAD_ARGUMENT", `'${field}' must be a multiple of ${VIDEO_LIMITS.dimensionStep}.`);
    }
  }

  const frames = requireInt(args.frames, "frames", VIDEO_LIMITS.minFrames, VIDEO_LIMITS.maxFrames, 49);
  const fps = requireInt(args.fps, "fps", VIDEO_LIMITS.minFps, VIDEO_LIMITS.maxFps, 16);

  return { ...base, width, height, frames, fps };
}

/**
 * The stock text-to-image graph, in ComfyUI's API format.
 *
 * Node ids are strings because that is what ComfyUI's `/prompt` endpoint reads;
 * links are `[nodeId, outputIndex]`. `CheckpointLoaderSimple` emits
 * `MODEL, CLIP, VAE` in that order, which is where the `0`/`1`/`2` indices come
 * from — they are positional, so a wrong one produces a type error from the
 * server rather than a wrong image.
 */
export function buildTextToImageGraph(request: ImageRequest, filenamePrefix: string): ComfyGraph {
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
        latent_image: ["4", 0],
      },
    },
    "6": { class_type: "VAEDecode", inputs: { samples: ["5", 0], vae: ["1", 2] } },
    "7": { class_type: "SaveImage", inputs: { filename_prefix: filenamePrefix, images: ["6", 0] } },
  };
}

/** Placeholders a user workflow may use, and what each is replaced with. */
export const WORKFLOW_PLACEHOLDERS = {
  "%prompt%": "prompt",
  "%negative_prompt%": "negativePrompt",
  "%checkpoint%": "checkpoint",
  "%seed%": "seed",
  "%width%": "width",
  "%height%": "height",
  "%steps%": "steps",
  "%cfg%": "cfg",
  "%batch%": "batch",
  /* Video only. Substituted when the request carries them, and left alone
   * otherwise — an image workflow containing `%frames%` is a mistake worth
   * seeing as an unreplaced token rather than silently filling with a made-up
   * number. `placeholdersReplaced` in the tool result is what makes that
   * visible. */
  "%frames%": "frames",
  "%fps%": "fps",
} as const;

const MAX_WORKFLOW_NODES = 500;

/**
 * Parse a user-exported API-format workflow and check it is one.
 *
 * The distinction that matters: ComfyUI's *UI* format (what "Save" produces) has
 * `nodes`/`links` arrays and `/prompt` rejects it. The API format (what "Save
 * (API format)" produces) is a flat id→node map. Users mix them up constantly,
 * so the failure names the export menu item rather than reporting a schema
 * mismatch.
 */
export function parseWorkflowGraph(text: string): ComfyGraph {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow file is not valid JSON.");
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow file must be a JSON object.");
  }
  const record = parsed as Record<string, unknown>;
  if (Array.isArray(record.nodes) || Array.isArray(record.links)) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "This looks like a ComfyUI editor workflow. Re-export it with 'Save (API format)'.");
  }
  const entries = Object.entries(record);
  if (entries.length === 0) throw new ComfyGraphError("COMFY_BAD_WORKFLOW", "The workflow has no nodes.");
  if (entries.length > MAX_WORKFLOW_NODES) {
    throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `The workflow has more than ${MAX_WORKFLOW_NODES} nodes.`);
  }
  const graph: ComfyGraph = {};
  for (const [id, value] of entries) {
    const node = value as { class_type?: unknown; inputs?: unknown };
    if (!value || typeof value !== "object" || typeof node.class_type !== "string") {
      throw new ComfyGraphError("COMFY_BAD_WORKFLOW", `Node '${id}' has no class_type. Re-export the workflow with 'Save (API format)'.`);
    }
    graph[id] = {
      class_type: node.class_type,
      inputs: node.inputs && typeof node.inputs === "object" && !Array.isArray(node.inputs) ? { ...(node.inputs as Record<string, unknown>) } : {},
    };
  }
  return graph;
}

/**
 * Replace `%name%` placeholders in a workflow's string inputs.
 *
 * Two substitution modes, because a ComfyUI input is typed. A value that is
 * *exactly* a numeric placeholder becomes a number — `"seed": "%seed%"` has to
 * end up as `"seed": 123`, since `"123"` is rejected by the node's own
 * validation. Anything else is a text splice, so `"a photo of %prompt%, 4k"`
 * works.
 *
 * Only `inputs` values are touched, and only strings: `class_type` and the
 * `[nodeId, index]` link arrays are left exactly as exported, so substitution
 * cannot rewire the graph.
 */
export function applyWorkflowPlaceholders(graph: ComfyGraph, request: ImageRequest | VideoRequest): { graph: ComfyGraph; replaced: string[] } {
  const numeric: Record<string, number> = {
    "%seed%": request.seed,
    "%width%": request.width,
    "%height%": request.height,
    "%steps%": request.steps,
    "%cfg%": request.cfg,
    "%batch%": request.batch,
  };
  // Only a video request offers these, so an image workflow that mentions them
  // keeps its literal `%frames%` and the caller is told which tokens were
  // replaced. Filling them from a default would put a number the user never
  // chose into the graph that drives the GPU.
  if ("frames" in request) {
    numeric["%frames%"] = request.frames;
    numeric["%fps%"] = request.fps;
  }
  const textual: Record<string, string> = {
    "%prompt%": request.prompt,
    "%negative_prompt%": request.negativePrompt,
    "%checkpoint%": request.checkpoint,
  };

  const replaced = new Set<string>();
  const out: ComfyGraph = {};
  for (const [id, node] of Object.entries(graph)) {
    const inputs: Record<string, unknown> = {};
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
      // A numeric placeholder embedded in a longer string would produce a
      // string where a number is required, so it is substituted textually and
      // ComfyUI reports the type error. Recorded here so the caller can say it
      // happened rather than leaving a silent `%seed%` in the graph.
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
