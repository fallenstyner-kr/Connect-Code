/**
 * Cowork Image Tools — 5 image domain tools for the agent.
 *
 * Tools:
 *   1. cowork_image_read_canvas — read canvas structure (objects, layers, dimensions)
 *   2. cowork_image_read_asset — read asset metadata (dimensions, format, provenance)
 *   3. cowork_image_generate — request image generation (returns candidates, no auto-apply)
 *   4. cowork_image_edit — request image edit (inpainting, variation, etc.)
 *   5. cowork_image_analyze — analyze image content (caption, OCR, etc.)
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/23-supplement... §4.1
 */

import type { ToolSpec, ToolImplementation, ToolResult } from "../../specs.js";
import type { ImageCanvasDocumentV1, ImageCanvasObject } from "../../../../cowork/contracts/image.js";
import { validateImageCanvas } from "../../../../cowork/image/validator.js";
import { buildRenderPlan } from "../../../../cowork/image/renderPlan.js";
import type { CoworkAsset } from "../../../../cowork/contracts/assets.js";

// ─── Tool Specs ───

/**
 * Identifiers the run supplies rather than the model — see
 * `coworkContextDefaults.ts`. Kept in `properties` so a supplied value is still
 * scope-checked; dropped from `required` because demanding them cost whole runs
 * (`Report/cowork-document-ai-error-analysis-2026-08-07.md`).
 */
const RUN_SUPPLIED = {
  projectId: { type: "string", description: "Optional; the current project is used when omitted." },
  artifactId: { type: "string", description: "Optional; the artifact this task is working on is used when omitted." },
  taskId: { type: "string", description: "Optional; the current task is used when omitted." },
  baseRevisionId: { type: "string", description: "Optional; this run's base revision is used when omitted." },
} as const;

export const COWORK_IMAGE_TOOL_SPECS: ToolSpec[] = [
  {
    name: "cowork_image_read_canvas",
    description: "Read the structure of an image canvas artifact. Returns canvas dimensions, background, objects (layers), and their properties.",
    inputSchema: {
      type: "object",
      required: [],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        revisionId: { type: "string", description: "Optional specific revision; defaults to HEAD." },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_image_read_asset",
    description: "Read metadata of a specific image asset. Returns dimensions, media type, byte length, provenance, and source.",
    inputSchema: {
      type: "object",
      required: ["assetId"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        assetId: { type: "string" },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_image_generate",
    description: "Request image generation from a text prompt. Returns candidate asset IDs for the user to choose from. The result is NOT applied automatically — the user must review and approve.",
    inputSchema: {
      type: "object",
      required: ["prompt", "size"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        taskId: RUN_SUPPLIED.taskId,
        prompt: { type: "string" },
        negativePrompt: { type: "string" },
        size: {
          type: "object",
          properties: { width: { type: "number" }, height: { type: "number" } },
        },
        count: { type: "number", description: "Number of variations to generate (default 1)." },
        style: { type: "string" },
      },
    },
    permission: "execute",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_image_edit",
    description: "Request image editing (inpainting, outpainting, variation, background removal, upscale). Returns candidate result asset IDs for user review. NOT applied automatically.",
    inputSchema: {
      type: "object",
      required: ["sourceAssetId", "prompt", "operation"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        taskId: RUN_SUPPLIED.taskId,
        artifactId: RUN_SUPPLIED.artifactId,
        baseRevisionId: RUN_SUPPLIED.baseRevisionId,
        sourceAssetId: { type: "string" },
        prompt: { type: "string" },
        maskAssetId: { type: "string" },
        operation: { type: "string", enum: ["inpainting", "outpainting", "variation", "background-removal", "upscale"] },
        strength: { type: "number" },
      },
    },
    permission: "execute",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_image_analyze",
    description: "Analyze an image asset. Returns caption/description, detected objects, and optional OCR text. Requires a provider with image analysis capability.",
    inputSchema: {
      type: "object",
      required: ["assetId"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        assetId: { type: "string" },
        analysisType: { type: "string", enum: ["caption", "ocr", "objects", "full"], description: "Type of analysis to perform." },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
];

// ─── Tool Implementations ───

/**
 * Build the image tools a host can actually serve.
 *
 * The three action tools are omitted when their provider callback is absent.
 * They used to be returned unconditionally and answer every call with "no
 * provider configured", which is worse than being missing: the model sees the
 * tool, calls it, is told to try something else, and often calls it again. The
 * caller that advertises the tool list then names capabilities the run does not
 * have. Registration and usability are the same thing here by construction.
 */
export function createImageTools(deps: {
  getCanvas: (projectId: string, artifactId: string, revisionId?: string) => Promise<ImageCanvasDocumentV1>;
  getAsset: (projectId: string, assetId: string) => Promise<CoworkAsset | undefined>;
  generateImage?: (req: unknown) => Promise<{ candidateAssetIds: string[] }>;
  editImage?: (req: unknown) => Promise<{ candidateAssetIds: string[] }>;
  analyzeImage?: (req: unknown) => Promise<{ caption?: string; ocrText?: string; objects?: string[] }>;
}): ToolImplementation[] {
  const { generateImage, editImage, analyzeImage } = deps;
  const tools: ToolImplementation[] = [
    // 1. Read canvas
    {
      spec: COWORK_IMAGE_TOOL_SPECS[0]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, revisionId } = input as { projectId: string; artifactId: string; revisionId?: string };
        const canvas = await deps.getCanvas(projectId, artifactId, revisionId);
        const validation = validateImageCanvas(canvas);
        const plan = buildRenderPlan(canvas);
        return {
          ok: true,
          content: {
            canvas: {
              width: canvas.canvas.width,
              height: canvas.canvas.height,
              background: canvas.canvas.background,
              colorSpace: canvas.canvas.colorSpace,
            },
            objects: canvas.objects.map((obj) => summarizeObject(obj)),
            objectOrder: canvas.objectOrder,
            metadata: canvas.metadata,
            validation: {
              ok: validation.ok,
              errors: validation.errors,
              warnings: validation.warnings,
            },
            renderPlan: {
              requiredAssetIds: plan.requiredAssetIds,
              stepCount: plan.steps.length,
            },
          },
        };
      },
    },
    // 2. Read asset
    {
      spec: COWORK_IMAGE_TOOL_SPECS[1]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, assetId } = input as { projectId: string; assetId: string };
        const asset = await deps.getAsset(projectId, assetId);
        if (!asset) {
          return { ok: false, content: { error: `Asset ${assetId} not found in project ${projectId}` } };
        }
        return { ok: true, content: asset };
      },
    },
  ];

  // 3. Generate
  if (generateImage) {
    tools.push({
      spec: COWORK_IMAGE_TOOL_SPECS[2]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const result = await generateImage(input);
        return {
          ok: true,
          content: {
            candidateAssetIds: result.candidateAssetIds,
            message: "Generation complete. User must review and select candidates to apply.",
          },
        };
      },
    });
  }

  // 4. Edit
  if (editImage) {
    tools.push({
      spec: COWORK_IMAGE_TOOL_SPECS[3]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const result = await editImage(input);
        return {
          ok: true,
          content: {
            candidateAssetIds: result.candidateAssetIds,
            message: "Edit complete. User must review and select candidates to apply.",
          },
        };
      },
    });
  }

  // 5. Analyze
  if (analyzeImage) {
    tools.push({
      spec: COWORK_IMAGE_TOOL_SPECS[4]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const result = await analyzeImage(input);
        return { ok: true, content: result };
      },
    });
  }

  return tools;
}

// ─── Helpers ───

function summarizeObject(obj: ImageCanvasObject): Record<string, unknown> {
  const base: Record<string, unknown> = {
    objectId: obj.objectId,
    type: obj.type,
    visible: obj.visible,
    locked: obj.locked,
    opacity: obj.opacity,
  };
  if (obj.type === "raster") {
    const r = obj;
    return {
      ...base,
      assetId: r.assetId,
      crop: r.crop,
      filters: r.filters,
      maskAssetId: r.maskAssetId,
    };
  }
  if (obj.type === "text") {
    const t = obj;
    return {
      ...base,
      text: t.text,
      fontFamily: t.fontFamily,
      fontSize: t.fontSize,
      fontWeight: t.fontWeight,
      alignment: t.alignment,
      color: t.color,
    };
  }
  if (obj.type === "shape") {
    const s = obj;
    return {
      ...base,
      shape: s.shape,
      fill: s.fill,
      stroke: s.stroke,
      strokeWidth: s.strokeWidth,
    };
  }
  // group
  const g = obj;
  return {
    ...base,
    childObjectIds: g.childObjectIds,
  };
}
