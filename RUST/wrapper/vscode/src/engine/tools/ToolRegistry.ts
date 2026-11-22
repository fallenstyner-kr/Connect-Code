import { BASE_TOOL_SPECS, type ToolImplementation, type ToolSpec } from "./specs.js";
import { normalizeToolName } from "./ToolName.js";

export class ToolRegistry {
  private readonly tools = new Map<string, ToolImplementation>();
  private readonly aliases = new Map<string, string>();

  register(tool: ToolImplementation): void {
    const name = normalizeToolName(tool.spec.name);
    if (this.tools.has(name)) throw new Error(`Tool already registered: ${name}`);
    if (this.aliases.has(name)) throw new Error(`Tool name conflicts with existing alias: ${name}`);
    const aliases = [...new Set((tool.spec.aliases ?? []).map(normalizeToolName))];
    for (const alias of aliases) {
      if (alias === name) continue;
      const existingCanonical = this.tools.has(alias);
      const existingAlias = this.aliases.get(alias);
      if (existingCanonical || (existingAlias !== undefined && existingAlias !== name)) {
        throw new Error(`Tool alias conflicts with an existing tool: ${alias}`);
      }
    }
    this.tools.set(name, { ...tool, spec: { ...tool.spec, name } });
    for (const alias of aliases) {
      if (alias !== name) this.aliases.set(alias, name);
    }
  }

  get(name: string): ToolImplementation | undefined {
    const normalized = normalizeToolName(name);
    return this.tools.get(this.aliases.get(normalized) ?? normalized);
  }

  specs(): ToolSpec[] {
    return [...this.tools.values()].map((tool) => tool.spec);
  }

  names(): string[] {
    return [...this.tools.keys()].sort();
  }
}

export function assertBaseSpecsRegistered(registry: ToolRegistry): void {
  for (const spec of BASE_TOOL_SPECS) {
    if (!registry.get(spec.name)) throw new Error(`Base tool missing: ${spec.name}`);
  }
}
