import { BUILTIN_MCP_CAPABILITIES } from "./mcp.js";
import { COWORK_NATIVE_CAPABILITIES } from "./cowork.js";
import type { ToolCapabilityManifestV1 } from "../types.js";

export const BUILTIN_CAPABILITIES: readonly ToolCapabilityManifestV1[] = [
  ...COWORK_NATIVE_CAPABILITIES,
  ...BUILTIN_MCP_CAPABILITIES,
];

export { COWORK_NATIVE_CAPABILITIES, BUILTIN_MCP_CAPABILITIES };
