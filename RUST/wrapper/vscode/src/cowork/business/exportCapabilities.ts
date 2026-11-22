/**
 * Cowork Business — Export capability matrix (single source of truth)
 *
 * The UI, the IPC contract, and the agent export handler all derive the set of
 * offerable formats from here so a format can never be shown to the user
 * without a renderer behind it (GUI_Plan/26 §7.2).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type { ExportFormat } from "../contracts/assets.js";

export type ExportableArtifactKind = "document" | "image";

/** Formats offered per artifact kind, in the order the UI should present them. */
export const EXPORT_FORMATS_BY_KIND: Readonly<Record<ExportableArtifactKind, readonly ExportFormat[]>> = {
  document: ["md", "html", "pdf", "docx", "pptx", "xlsx"],
  image: ["png", "jpeg", "webp"],
};

/**
 * Formats whose renderer needs a host BrowserWindow and therefore run in the
 * Electron main process, not the agent utility process:
 *   - `pdf` needs font shaping and page layout,
 *   - the raster formats need an image codec to encode, and compositing the
 *     canvas layers requires a 2D context. The agent process has neither, so a
 *     host-neutral renderer could only ever guess at the bytes.
 */
export const HOST_RENDERED_EXPORT_FORMATS: readonly ExportFormat[] = ["pdf", "png", "jpeg", "webp"];

/**
 * Formats the host-neutral agent export path can render on its own.
 *
 * `pptx` and `xlsx` joined this list when Office export moved in process
 * (GUI_Plan 40). They were previously delegated to managed MCP sidecars, which
 * meant the export only worked when PowerPoint/Excel were installed, COM was
 * registered, the session was interactive and a verified sidecar binary was on
 * disk. OOXML is a ZIP of XML parts, so the renderers write it directly and the
 * whole install/preflight surface disappears with them.
 */
export const AGENT_RENDERED_EXPORT_FORMATS: readonly ExportFormat[] = ["md", "html", "docx", "pptx", "xlsx"];

/**
 * Formats still delegated to a managed MCP server.
 *
 * Empty by design. Kept as the seam that decides routing so adding a delegated
 * format later cannot be done by editing a condition somewhere in the agent.
 */
export const MCP_RENDERED_EXPORT_FORMATS: readonly ExportFormat[] = [];

export function isAgentRenderedExportFormat(format: string): format is ExportFormat {
  return (AGENT_RENDERED_EXPORT_FORMATS as readonly string[]).includes(format);
}

export function isHostRenderedExportFormat(format: string): format is ExportFormat {
  return (HOST_RENDERED_EXPORT_FORMATS as readonly string[]).includes(format);
}

/** True when `format` is a valid export target for an artifact of `kind`. */
export function supportsExportFormat(kind: ExportableArtifactKind, format: string): format is ExportFormat {
  return (EXPORT_FORMATS_BY_KIND[kind] as readonly string[]).includes(format);
}
