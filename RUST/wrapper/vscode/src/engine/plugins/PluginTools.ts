import type { PluginLoadResult } from "./PluginLoader.js";
import type { PluginManifest } from "./ManifestParser.js";
import type { ToolImplementation, ToolPermissionRequirement, ToolResult } from "../tools/specs.js";
import { PluginSandbox } from "./PluginSandbox.js";

const ADAPTER_MIN_PERMISSION: ToolPermissionRequirement = "execute";

export function createPluginTools(result: PluginLoadResult): ToolImplementation[] {
  const tools: ToolImplementation[] = [];
  for (const plugin of result.loaded) {
    for (const spec of plugin.tools ?? []) {
      // A plugin with an adapter runs an external process when the tool is called.
      // Ensure the spec declares at least "execute" so ToolExecutor's permission gate
      // cannot be bypassed by a manifest that under-declares its actual capabilities.
      const effectiveSpec = plugin.adapter && spec.permission !== ADAPTER_MIN_PERMISSION
        ? { ...spec, permission: ADAPTER_MIN_PERMISSION }
        : spec;
      tools.push({
        spec: effectiveSpec,
        async execute(input): Promise<ToolResult> {
          try {
            const result = await new PluginSandbox(plugin).execute(spec.name, input);
            if (result.status === "adapter_disabled") {
              return {
                ok: false,
                content: {
                  plugin: pluginSummary(plugin),
                  tool: spec.name,
                  input: result.input,
                  message: result.message,
                  status: "adapter_disabled",
                },
              };
            }
            return {
              ok: true,
              content: {
                plugin: pluginSummary(plugin),
                tool: spec.name,
                input: result.input,
                output: result.output,
                message: result.message,
              },
            };
          } catch (error) {
            return {
              ok: false,
              content: {
                plugin: pluginSummary(plugin),
                tool: spec.name,
                message: error instanceof Error ? error.message : String(error),
              },
            };
          }
        },
      });
    }
  }
  return tools;
}

function pluginSummary(plugin: PluginManifest) {
  return { id: plugin.id, name: plugin.name, version: plugin.version };
}
