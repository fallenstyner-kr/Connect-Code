/**
 * Image Generation Provider — Port interface.
 *
 * Abstract port for providers that support image generation, editing,
 * and analysis. Implemented by provider adapters (OpenAI, Anthropic, etc.).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §5; GUI_Plan/23 §11
 */

import type { GenerateImageRequest, EditImageRequest } from "../cowork/contracts/image.js";

export interface ImageProviderCapabilities {
  /** Text-to-image generation. */
  canGenerate: boolean;
  /** Image editing (inpainting, outpainting, variation). */
  canEdit: boolean;
  /** Image analysis (captioning, OCR, object detection). */
  canAnalyze: boolean;
  /** Background removal. */
  canRemoveBackground: boolean;
  /** Upscaling. */
  canUpscale: boolean;
  /** Maximum output dimensions. */
  maxOutputDimension: number;
  /** Supported output formats. */
  supportedFormats: string[];
}

export interface GeneratedImage {
  assetId: string;
  width: number;
  height: number;
  mediaType: string;
  /** Base64-encoded image data (for IPC transfer). */
  base64Data?: string;
  /** File path (for direct file-based transfer). */
  filePath?: string;
}

export interface ImageAnalysisResult {
  caption?: string;
  ocrText?: string;
  objects?: string[];
  tags?: string[];
}

export interface ImageGenerationProvider {
  readonly providerId: string;
  readonly model: string;

  getCapabilities(): ImageProviderCapabilities;

  generate(request: GenerateImageRequest, signal: AbortSignal): Promise<{ candidates: GeneratedImage[] }>;

  edit(request: EditImageRequest, signal: AbortSignal): Promise<{ candidates: GeneratedImage[] }>;

  analyze(
    input: { assetId: string; imageData: Uint8Array; analysisType: "caption" | "ocr" | "objects" | "full" },
    signal: AbortSignal,
  ): Promise<ImageAnalysisResult>;
}

/**
 * No-op provider for when no image generation provider is configured.
 */
export class NullImageGenerationProvider implements ImageGenerationProvider {
  readonly providerId = "null";
  readonly model = "none";

  private static readonly CAPS: ImageProviderCapabilities = {
    canGenerate: false,
    canEdit: false,
    canAnalyze: false,
    canRemoveBackground: false,
    canUpscale: false,
    maxOutputDimension: 0,
    supportedFormats: [],
  };

  getCapabilities(): ImageProviderCapabilities {
    return NullImageGenerationProvider.CAPS;
  }

  async generate(): Promise<{ candidates: GeneratedImage[] }> {
    throw new Error("IMAGE_CAPABILITY_NOT_SUPPORTED: No image generation provider configured");
  }

  async edit(): Promise<{ candidates: GeneratedImage[] }> {
    throw new Error("IMAGE_CAPABILITY_NOT_SUPPORTED: No image edit provider configured");
  }

  async analyze(): Promise<ImageAnalysisResult> {
    throw new Error("IMAGE_CAPABILITY_NOT_SUPPORTED: No image analysis provider configured");
  }
}
