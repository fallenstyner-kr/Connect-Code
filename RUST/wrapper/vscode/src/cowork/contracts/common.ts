/**
 * Cowork Domain Contracts — Common shared types
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export interface ColorValue {
  /** Hex string, e.g. "#ffffff" or "#ff000080" (with alpha). */
  hex: string;
}

export interface NormalizedRect {
  /** 0..1 relative to the source image. */
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Affine transform in canvas pixel space. */
export interface Transform2D {
  /** [a, b, c, d, e, f] matrix. */
  matrix: [number, number, number, number, number, number];
}

export const IDENTITY_TRANSFORM: Transform2D = {
  matrix: [1, 0, 0, 1, 0, 0],
};

/** Generate a collision-safe, non-guessable id with a prefix. */
export function generateId(prefix: string): string {
  const rand =
    typeof crypto !== "undefined" && "randomUUID" in crypto
      ? crypto.randomUUID().replace(/-/g, "")
      : Math.random().toString(36).slice(2) + Date.now().toString(36);
  return `${prefix}_${rand}`;
}

export function nowIso(): string {
  return new Date().toISOString();
}
