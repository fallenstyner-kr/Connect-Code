import type { ConnectSettings } from "../../../config/schema.js";
import { GstackLoader } from "../../../skills/GstackLoader.js";
import type { ToolImplementation } from "../specs.js";
import type { ToolRegistry } from "../ToolRegistry.js";

export function createRegistryTools(registry: ToolRegistry, settings: ConnectSettings): ToolImplementation[] {
  return [
    {
      spec: {
        name: "tool_search",
        description: "Search registered tool schemas by name, description, or permission.",
        inputSchema: { type: "object", properties: { query: { type: "string" }, limit: { type: "number" } } },
        permission: "read",
        hostSupport: { vsix: true, cli: true },
      },
      async execute(input) {
        const query = stringField(input, "query")?.toLowerCase() ?? "";
        const limit = Math.max(1, Math.min(100, numberField(input, "limit") ?? 20));
        const matches = registry.specs().filter((spec) => {
          const haystack = `${spec.name} ${spec.description} ${spec.permission}`.toLowerCase();
          return !query || haystack.includes(query);
        });
        return { ok: true, content: matches.slice(0, limit).map((spec) => ({ name: spec.name, description: spec.description, permission: spec.permission, inputSchema: spec.inputSchema })) };
      },
    },
    {
      spec: {
        name: "skill",
        description: "List or read bundled gstack workflow skill prompts.",
        inputSchema: { type: "object", properties: { action: { type: "string" }, name: { type: "string" } } },
        permission: "read",
        hostSupport: { vsix: true, cli: true },
      },
      async execute(input, context) {
        const action = stringField(input, "action") ?? "list";
        const loader = new GstackLoader(context.workspaceRoot);
        if (action === "list") {
          const skills = await loader.list();
          return { ok: true, content: skills.map((skill) => ({ name: skill.name, title: skill.title, path: skill.path })) };
        }
        if (action === "read") {
          const name = stringField(input, "name");
          if (!name) throw new Error("name is required for skill read");
          const skill = await loader.get(name);
          if (!skill) return { ok: false, content: `Skill not found: ${name}` };
          return { ok: true, content: skill };
        }
        return { ok: false, content: `Unknown skill action: ${action}. Use list or read.` };
      },
    },
    {
      spec: {
        name: "registry_status",
        description: "Report model/profile/tool registry status without secrets.",
        inputSchema: { type: "object", properties: {} },
        permission: "read",
        hostSupport: { vsix: true, cli: true },
      },
      async execute() {
        return {
          ok: true,
          content: {
            activeProfileId: settings.activeProfileId,
            profiles: settings.profiles.map((profile) => ({ id: profile.id, label: profile.label, engine: profile.engine, model: profile.model, baseUrlConfigured: !!profile.baseUrl })),
            tools: registry.names(),
          },
        };
      },
    },
  ];
}

function stringField(input: unknown, key: string): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[key];
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function numberField(input: unknown, key: string): number | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[key];
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}
