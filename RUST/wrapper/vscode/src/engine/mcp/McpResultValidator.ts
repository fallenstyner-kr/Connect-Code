/**
 * Bounds and type-checks an MCP `tools/call` result before it reaches the model
 * or the renderer (GUI_Plan 38 §7.4).
 *
 * An MCP server is a separate process the app does not control. Its result is
 * untrusted input in the ordinary sense — but the failure mode that matters
 * here is not a malformed field, it is a *large* one: a server that returns a
 * 40 MB base64 screenshot pushes the whole context window out and can cost real
 * money before anyone notices. Every limit below is therefore a hard cap, not a
 * warning, and the caps apply per item as well as to the total, so a thousand
 * small items cannot do what one large item is stopped from doing.
 */

export type McpContentKind = "text" | "image" | "audio" | "resource" | "resource_link";

export interface McpResultLimits {
  /** Total serialized bytes across all content items. */
  maxTotalBytes: number;
  /** Bytes for any single content item. */
  maxItemBytes: number;
  /** Decoded bytes for one base64 payload (image/audio). */
  maxBinaryBytes: number;
  maxItems: number;
}

export const DEFAULT_MCP_RESULT_LIMITS: McpResultLimits = {
  maxTotalBytes: 262_144,
  maxItemBytes: 131_072,
  maxBinaryBytes: 4 * 1024 * 1024,
  maxItems: 64,
};

export interface McpValidatedResult {
  isError: boolean;
  items: Array<{ kind: McpContentKind; bytes: number }>;
  totalBytes: number;
  /** Structured content, present only when the server sent it and it fit. */
  structuredContent?: unknown;
}

export class McpResultError extends Error {
  constructor(readonly code: string, readonly detail?: string) {
    // No content is interpolated into the message: the whole point of a size
    // failure is that the value must not be copied anywhere else.
    super(detail ? `${code}:${detail}` : code);
    this.name = "McpResultError";
  }
}

const KINDS = new Set<McpContentKind>(["text", "image", "audio", "resource", "resource_link"]);

export function validateMcpResult(raw: unknown, limits: McpResultLimits = DEFAULT_MCP_RESULT_LIMITS): McpValidatedResult {
  if (!raw || typeof raw !== "object") throw new McpResultError("MCP_RESULT_MALFORMED");
  const result = raw as { content?: unknown; isError?: unknown; structuredContent?: unknown };

  const content = result.content;
  if (content !== undefined && !Array.isArray(content)) throw new McpResultError("MCP_RESULT_MALFORMED", "content");
  const rawItems: unknown[] = Array.isArray(content) ? content : [];
  if (rawItems.length > limits.maxItems) throw new McpResultError("MCP_RESULT_TOO_MANY_ITEMS");

  const items: McpValidatedResult["items"] = [];
  let totalBytes = 0;
  for (const entry of rawItems) {
    if (!entry || typeof entry !== "object") throw new McpResultError("MCP_RESULT_MALFORMED", "item");
    const item = entry as { type?: unknown; text?: unknown; data?: unknown };
    if (typeof item.type !== "string" || !KINDS.has(item.type as McpContentKind)) {
      throw new McpResultError("MCP_RESULT_CONTENT_TYPE_UNSUPPORTED");
    }
    const kind = item.type as McpContentKind;

    if (kind === "image" || kind === "audio") {
      if (typeof item.data !== "string") throw new McpResultError("MCP_RESULT_MALFORMED", kind);
      // Decoded size, not the base64 length: the encoded form is 4/3 larger and
      // checking it would let a payload a third over the limit through.
      const decoded = Math.floor((item.data.length * 3) / 4);
      if (decoded > limits.maxBinaryBytes) throw new McpResultError("MCP_RESULT_BINARY_TOO_LARGE");
      totalBytes += decoded;
      items.push({ kind, bytes: decoded });
      continue;
    }

    const bytes = byteLength(kind === "text" ? String(item.text ?? "") : JSON.stringify(entry));
    if (bytes > limits.maxItemBytes) throw new McpResultError("MCP_RESULT_ITEM_TOO_LARGE");
    totalBytes += bytes;
    items.push({ kind, bytes });
  }

  let structuredContent: unknown;
  if (result.structuredContent !== undefined) {
    const bytes = byteLength(JSON.stringify(result.structuredContent));
    if (bytes > limits.maxItemBytes) throw new McpResultError("MCP_RESULT_ITEM_TOO_LARGE", "structuredContent");
    totalBytes += bytes;
    structuredContent = result.structuredContent;
  }

  if (totalBytes > limits.maxTotalBytes) throw new McpResultError("MCP_RESULT_TOO_LARGE");

  return { isError: result.isError === true, items, totalBytes, structuredContent };
}

function byteLength(value: string): number {
  return new TextEncoder().encode(value).length;
}
