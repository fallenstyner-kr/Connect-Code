import type { ToolSpec } from "../engine/tools/specs.js";

export function toOpenAiTools(specs: ToolSpec[]): unknown[] {
  return specs.map((spec) => ({
    type: "function",
    function: {
      name: spec.name,
      description: spec.description,
      parameters: spec.inputSchema,
    },
  }));
}

export function toAnthropicTools(specs: ToolSpec[]): unknown[] {
  return specs.map((spec) => ({
    name: spec.name,
    description: spec.description,
    input_schema: spec.inputSchema,
  }));
}
