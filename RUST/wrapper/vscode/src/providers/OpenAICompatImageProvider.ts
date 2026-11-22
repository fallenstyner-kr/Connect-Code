/**
 * OpenAI-Compatible Image Provider — Adapter for OpenAI DALL-E and compatible endpoints.
 *
 * Supports:
 *   - Text-to-image generation (dall-e-3, dall-e-2)
 *   - Image editing (inpainting with mask)
 *   - Image analysis (via vision models like gpt-4o)
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §5; GUI_Plan/23 §11.2
 */

import type {
  ImageGenerationProvider,
  ImageProviderCapabilities,
  GeneratedImage,
  ImageAnalysisResult,
} from "./ImageGenerationProvider.js";
import type { GenerateImageRequest, EditImageRequest } from "../cowork/contracts/image.js";
import { providerErrorMessage, providerFetch, readBodyJson } from "./ProviderFetch.js";
import { describeImageCapabilities } from "./providerCapabilities.js";

export interface OpenAICompatImageProviderOptions {
  providerId: string;
  model: string;
  baseUrl: string;
  apiKey: string;
  /** Analysis model (e.g. "gpt-4o") for image analysis. */
  analysisModel?: string;
}

export class OpenAICompatImageProvider implements ImageGenerationProvider {
  readonly providerId: string;
  readonly model: string;
  private readonly opts: OpenAICompatImageProviderOptions;

  constructor(opts: OpenAICompatImageProviderOptions) {
    this.opts = opts;
    this.providerId = opts.providerId;
    this.model = opts.model;
  }

  /**
   * Delegated to `describeImageCapabilities` (P3-16) rather than derived here.
   *
   * The router has to answer the same question — "can this profile generate?" —
   * *before* the provider exists, to pick which profile to build one from. Two
   * copies of the derivation would eventually disagree, and the failure mode is
   * the worst kind: a job routed to a provider that then refuses it.
   */
  getCapabilities(): ImageProviderCapabilities {
    return describeImageCapabilities({
      engine: "openai-compat",
      model: this.model,
      analysisModel: this.opts.analysisModel,
    });
  }

  async generate(request: GenerateImageRequest, signal: AbortSignal): Promise<{ candidates: GeneratedImage[] }> {
    const caps = this.getCapabilities();
    if (!caps.canGenerate) {
      throw new Error(`IMAGE_CAPABILITY_NOT_SUPPORTED: Provider ${this.providerId} model ${this.model} does not support image generation`);
    }

    const sizeStr = formatSize(request.size, this.model);
    const body: Record<string, unknown> = {
      model: this.model,
      prompt: request.prompt,
      n: Math.min(request.count, 1), // dall-e-3 only supports n=1
      size: sizeStr,
      response_format: "b64_json",
    };

    if (request.style) {
      body.style = request.style;
    }

    const url = `${this.opts.baseUrl}/images/generations`;
    const response = await this.fetchJson(url, body, signal);

    const candidates: GeneratedImage[] = [];
    if (response.data && Array.isArray(response.data)) {
      for (const item of response.data) {
        const base64 = item.b64_json as string | undefined;
        const url = item.url as string | undefined;
        if (base64) {
          candidates.push({
            assetId: `gen_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`,
            width: request.size.width,
            height: request.size.height,
            mediaType: "image/png",
            base64Data: base64,
          });
        } else if (url) {
          // A provider-controlled URL is an untrusted redirect target. Fetching
          // it would let a malicious OpenAI-compatible endpoint turn image
          // generation into SSRF or an unbounded-memory download. Requests ask
          // for b64_json; reject URL-only responses until a separately audited
          // allowlist + streaming-size-cap downloader is available.
          throw new Error("IMAGE_PROVIDER_URL_RESPONSE_NOT_ALLOWED");
        }
      }
    }

    return { candidates };
  }

  async edit(request: EditImageRequest, signal: AbortSignal): Promise<{ candidates: GeneratedImage[] }> {
    const caps = this.getCapabilities();
    if (!caps.canEdit) {
      throw new Error(`IMAGE_CAPABILITY_NOT_SUPPORTED: Provider ${this.providerId} model ${this.model} does not support image editing`);
    }

    // OpenAI image edit requires multipart form data with image + mask
    // This is a simplified implementation — the host layer handles the actual HTTP call
    if (!request.sourceImage || request.sourceImage.byteLength === 0) {
      throw new Error("IMAGE_SOURCE_BYTES_REQUIRED");
    }
    const form = new FormData();
    form.append("model", this.model);
    form.append("prompt", request.prompt);
    form.append("n", "1");
    form.append("size", "1024x1024");
    form.append("response_format", "b64_json");
    form.append("image", new Blob([copyBlobBytes(request.sourceImage)], { type: "image/png" }), "source.png");
    if (request.maskImage && request.maskImage.byteLength > 0) {
      form.append("mask", new Blob([copyBlobBytes(request.maskImage)], { type: "image/png" }), "mask.png");
    }

    const url = `${this.opts.baseUrl}/images/edits`;
    const response = await this.fetchForm(url, form, signal);

    const candidates: GeneratedImage[] = [];
    if (response.data && Array.isArray(response.data)) {
      for (const item of response.data) {
        const base64 = item.b64_json as string | undefined;
        if (base64) {
          candidates.push({
            assetId: `edit_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`,
            width: 1024,
            height: 1024,
            mediaType: "image/png",
            base64Data: base64,
          });
        }
      }
    }

    return { candidates };
  }

  async analyze(
    input: { assetId: string; imageData: Uint8Array; analysisType: "caption" | "ocr" | "objects" | "full" },
    signal: AbortSignal,
  ): Promise<ImageAnalysisResult> {
    const caps = this.getCapabilities();
    if (!caps.canAnalyze) {
      throw new Error(`IMAGE_CAPABILITY_NOT_SUPPORTED: Provider ${this.providerId} does not support image analysis`);
    }

    const analysisModel = this.opts.analysisModel ?? "gpt-4o";
    const base64 = bytesToBase64(input.imageData);
    const mediaType = "image/png";

    const prompt = input.analysisType === "ocr"
      ? "Extract all text from this image. Return only the extracted text."
      : input.analysisType === "objects"
      ? "List all objects detected in this image. Return as a JSON array of strings."
      : input.analysisType === "caption"
      ? "Provide a detailed description/caption of this image."
      : "Analyze this image: provide a caption, list detected objects, and extract any text.";

    const body = {
      model: analysisModel,
      messages: [
        {
          role: "user",
          content: [
            { type: "text", text: prompt },
            {
              type: "image_url",
              image_url: { url: `data:${mediaType};base64,${base64}` },
            },
          ],
        },
      ],
      max_tokens: 1000,
    };

    const url = `${this.opts.baseUrl}/chat/completions`;
    const response = await this.fetchJson(url, body, signal);

    const choices = response["choices"] as Array<{ message?: { content?: string } }> | undefined;
    const content = choices?.[0]?.message?.content ?? "";
    const result: ImageAnalysisResult = {};

    if (input.analysisType === "caption" || input.analysisType === "full") {
      result.caption = content;
    }
    if (input.analysisType === "ocr" || input.analysisType === "full") {
      result.ocrText = content;
    }
    if (input.analysisType === "objects" || input.analysisType === "full") {
      try {
        result.objects = JSON.parse(content);
      } catch {
        result.objects = [content];
      }
    }

    return result;
  }

  private async fetchJson(url: string, body: Record<string, unknown>, signal: AbortSignal): Promise<Record<string, unknown>> {
    const response = await providerFetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${this.opts.apiKey}`,
      },
      body: JSON.stringify(body),
      signal,
    }, { timeoutMs: 120000 });

    if (!response.ok) {
      const detail = await providerErrorMessage("IMAGE_PROVIDER_ERROR", response, 120000, signal);
      throw new Error(detail);
    }

    try {
      return await readBodyJson<Record<string, unknown>>(response, 120000, signal);
    } catch (error) {
      throw new Error(`IMAGE_PROVIDER_INVALID_RESPONSE: ${error instanceof Error ? error.message : String(error)}`);
    }
  }

  private async fetchForm(url: string, body: FormData, signal: AbortSignal): Promise<Record<string, unknown>> {
    const response = await providerFetch(url, {
      method: "POST",
      headers: { Authorization: `Bearer ${this.opts.apiKey}` },
      body,
      signal,
    }, { timeoutMs: 120000 });
    if (!response.ok) {
      const detail = await providerErrorMessage("IMAGE_PROVIDER_ERROR", response, 120000, signal);
      throw new Error(detail);
    }
    try {
      return await readBodyJson<Record<string, unknown>>(response, 120000, signal);
    } catch (error) {
      throw new Error(`IMAGE_PROVIDER_INVALID_RESPONSE: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
}

// ─── Helpers ───

function formatSize(size: { width: number; height: number }, model: string): string {
  // DALL-E models use predefined size strings
  if (model.startsWith("dall-e")) {
    const max = Math.max(size.width, size.height);
    if (max <= 256) return "256x256";
    if (max <= 512) return "512x512";
    if (max <= 1024) return "1024x1024";
    if (model === "dall-e-3") return "1024x1024"; // dall-e-3 supports 1024, 1792, 1024x1792
    return "1024x1024";
  }
  return `${size.width}x${size.height}`;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const chunk = bytes.subarray(i, i + chunkSize);
    binary += String.fromCharCode(...chunk);
  }
  return typeof btoa !== "undefined" ? btoa(binary) : Buffer.from(binary, "binary").toString("base64");
}

/** Copy away a possible SharedArrayBuffer-backed view before FormData/Blob. */
function copyBlobBytes(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy;
}
