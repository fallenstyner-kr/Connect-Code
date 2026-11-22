/**
 * Cowork Security — Asset Validator
 *
 * Validates assets at ingress for size, type, and safety.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §4; GUI_Plan/07 §6
 */

import type { CoworkAsset, AssetLimits } from "../contracts/assets.js";
import { DEFAULT_ASSET_LIMITS } from "../contracts/assets.js";

export interface AssetValidationResult {
  ok: boolean;
  errors: string[];
  warnings: string[];
  sanitized?: {
    mediaType: string;
    originalName: string;
  };
}

/** Allowed media types for Cowork assets. */
const ALLOWED_MEDIA_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/gif",
  "image/svg+xml",
  "text/markdown",
  "text/plain",
  "text/html",
  "application/json",
]);

/** File extensions that are always rejected (executable/script types). */
const BLOCKED_EXTENSIONS = new Set([
  ".exe", ".bat", ".cmd", ".ps1", ".sh", ".bash", ".com", ".scr", ".msi",
  ".dll", ".js", ".mjs", ".vbs", ".jar", ".app", ".action",
  ".apk", ".deb", ".rpm", ".dmg", ".pkg",
]);

/**
 * Validate an asset at ingress.
 */
export function validateAsset(input: {
  mediaType: string;
  originalName: string;
  byteLength: number;
  width?: number;
  height?: number;
  limits?: Partial<AssetLimits>;
}): AssetValidationResult {
  const errors: string[] = [];
  const warnings: string[] = [];
  const limits = { ...DEFAULT_ASSET_LIMITS, ...input.limits };

  // Check file extension
  const ext = getExtension(input.originalName);
  if (ext && BLOCKED_EXTENSIONS.has(ext.toLowerCase())) {
    errors.push(`Blocked file extension: ${ext}`);
  }

  // Check media type
  if (!ALLOWED_MEDIA_TYPES.has(input.mediaType)) {
    // Allow unknown types but warn
    warnings.push(`Unverified media type: ${input.mediaType}`);
  }

  // Check size limits
  if (input.byteLength > limits.maxSingleBytes) {
    errors.push(`Asset size ${formatBytes(input.byteLength)} exceeds max ${formatBytes(limits.maxSingleBytes)}`);
  }

  // Check image dimensions
  if (input.width && input.height) {
    if (input.width > limits.maxDecodedDimension || input.height > limits.maxDecodedDimension) {
      errors.push(`Image dimensions ${input.width}x${input.height} exceed max ${limits.maxDecodedDimension}`);
    }
    const totalPixels = input.width * input.height;
    if (totalPixels > limits.maxTotalPixels) {
      errors.push(`Total pixels ${totalPixels} exceed max ${limits.maxTotalPixels}`);
    }
  }

  // Check for path traversal in filename
  if (input.originalName.includes("..") || input.originalName.includes("/") || input.originalName.includes("\\")) {
    errors.push("Asset name contains path separators or traversal sequences");
  }

  return {
    ok: errors.length === 0,
    errors,
    warnings,
    sanitized: errors.length === 0 ? {
      mediaType: input.mediaType,
      originalName: sanitizeFileName(input.originalName),
    } : undefined,
  };
}

/**
 * Validate project asset count and total size.
 */
export function validateProjectAssetLimits(input: {
  assetCount: number;
  totalBytes: number;
  limits?: Partial<AssetLimits>;
}): AssetValidationResult {
  const limits = { ...DEFAULT_ASSET_LIMITS, ...input.limits };
  const errors: string[] = [];
  const warnings: string[] = [];

  if (input.assetCount > limits.maxAssetsPerProject) {
    errors.push(`Asset count ${input.assetCount} exceeds max ${limits.maxAssetsPerProject}`);
  }
  if (input.totalBytes > limits.maxTotalBytesPerProject) {
    errors.push(`Total asset size ${formatBytes(input.totalBytes)} exceeds max ${formatBytes(limits.maxTotalBytesPerProject)}`);
  }

  // Warn at 80% capacity
  if (input.assetCount > limits.maxAssetsPerProject * 0.8) {
    warnings.push(`Asset count approaching limit (${input.assetCount}/${limits.maxAssetsPerProject})`);
  }
  if (input.totalBytes > limits.maxTotalBytesPerProject * 0.8) {
    warnings.push(`Total asset size approaching limit (${formatBytes(input.totalBytes)}/${formatBytes(limits.maxTotalBytesPerProject)})`);
  }

  return { ok: errors.length === 0, errors, warnings };
}

/**
 * Check if a media type is an image.
 */
export function isImageAsset(mediaType: string): boolean {
  return mediaType.startsWith("image/");
}

/**
 * Sanitize a filename for safe storage.
 */
export function sanitizeFileName(name: string): string {
  return name
    .replace(/[<>:"/\\|?*]/g, "_")
    .replace(/\.\./g, "_")
    .replace(/\s+/g, "_")
    .slice(0, 255);
}

function getExtension(filename: string): string {
  const idx = filename.lastIndexOf(".");
  return idx >= 0 ? filename.slice(idx) : "";
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}
